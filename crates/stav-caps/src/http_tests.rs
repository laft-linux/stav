//! Tests of the HTTP module.
//!
//! The network tests run against a server in this process on `127.0.0.1`,
//! which answers one connection with one canned response, so they never
//! reach another machine.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use stav::{HostValue, StavType, Value};

use super::*;

/// A server on `127.0.0.1` that answers one connection per response.
struct Server {
    origin: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Server {
    /// Starts a server whose answers are the raw `responses`, in order.
    fn new(responses: &[&str]) -> Self {
        Self::with(responses.iter().map(|s| s.as_bytes().to_vec()).collect())
    }

    /// Starts a server whose answers are the raw `responses` bytes, in
    /// order, for a body that is not UTF-8.
    fn new_bytes(responses: &[&[u8]]) -> Self {
        Self::with(responses.iter().map(|response| response.to_vec()).collect())
    }

    /// Starts a server whose answers are `responses`, with `Connection:
    /// close` added, so that a client never reuses a connection.
    fn with(mut responses: Vec<Vec<u8>>) -> Self {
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
    fn finish(self) -> Vec<String> {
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
fn header(head: &str, name: &str) -> Option<String> {
    head.lines()
        .find(|line| line.to_ascii_lowercase().starts_with(&format!("{name}:")))
        .map(|line| {
            line.split_once(':')
                .map(|(_, value)| value.trim().to_owned())
        })
        .unwrap_or_default()
}

/// Returns a request with the fields these tests vary.
fn request(method: &str, url: &str) -> Request {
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
fn error(response: &Response) -> String {
    match response {
        Response::Ok { .. } => panic!("the response is ok: {response:?}"),
        Response::Failed { error, .. } | Response::Unknown { error, .. } => error.clone(),
    }
}

#[test]
fn an_origin_that_is_not_allowed_is_refused() {
    let client = Client::new();
    let response = client.send(&request("GET", "https://example.com/x"));
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
    assert!(
        error(&response).contains("origin not allowed"),
        "{response:?}"
    );
}

#[test]
fn a_request_keeps_its_id() {
    let client = Client::new();
    let mut request = request("GET", "https://example.com/x");
    request.id = "seven".to_owned();
    let response = client.send(&request);
    assert_eq!(
        match response {
            Response::Failed { id, .. } | Response::Unknown { id, .. } => id,
            Response::Ok { id, .. } => id,
        },
        "seven"
    );
}

#[test]
fn an_origin_is_the_scheme_the_host_and_the_port() {
    let client = Client::new()
        .allow_origin("https://api.example.com")
        .expect("the origin is valid");
    let sends = |url: &str| client.send(&request("GET", url));
    for url in [
        "http://api.example.com/x",
        "https://api.example.com:8443/x",
        "https://other.example.com/x",
        "https://api.example.com.evil.org/x",
    ] {
        let response = sends(url);
        assert!(error(&response).contains("origin not allowed"), "{url}");
    }
}

#[test]
fn a_host_with_a_trailing_dot_or_a_non_ascii_name_is_refused() {
    for origin in [
        "https://api.example.com.",
        "https://bücher.example",
        "ftp://example.com",
        "example.com",
        "https://",
    ] {
        assert!(
            Client::new().allow_origin(origin).is_err(),
            "{origin} is not an origin"
        );
    }
}

#[test]
fn a_url_with_user_information_is_refused() {
    let client = Client::new()
        .allow_origin("https://example.com")
        .expect("the origin is valid");
    let response = client.send(&request("GET", "https://user:pass@example.com/x"));
    assert!(
        error(&response).contains("user information"),
        "{response:?}"
    );
}

#[test]
fn a_header_the_client_owns_is_refused() {
    let client = Client::new()
        .allow_origin("https://example.com")
        .expect("the origin is valid");
    for name in [
        "Authorization",
        "Cookie",
        "Host",
        "Content-Length",
        "Transfer-Encoding",
        "Connection",
        "Keep-Alive",
        "TE",
        "Trailer",
        "Upgrade",
        "Proxy-Authorization",
    ] {
        let mut request = request("GET", "https://example.com/x");
        request.headers.insert(name.to_owned(), "value".to_owned());
        let response = client.send(&request);
        assert!(matches!(response, Response::Failed { .. }), "{name}");
        assert!(
            error(&response).starts_with("header not allowed"),
            "{name}: {response:?}"
        );
    }
}

#[test]
fn a_header_that_is_not_a_header_is_refused() {
    let client = Client::new()
        .allow_origin("https://example.com")
        .expect("the origin is valid");
    for (name, value) in [
        ("Bad Name", "value"),
        ("X-Ok", "line\r\nInjected: yes"),
        ("X-Ok", "nul\0value"),
        ("", "value"),
    ] {
        let mut request = request("GET", "https://example.com/x");
        request.headers.insert(name.to_owned(), value.to_owned());
        let response = client.send(&request);
        assert!(
            matches!(response, Response::Failed { .. }),
            "{name:?}: {response:?}"
        );
    }
}

#[test]
fn a_method_that_is_not_a_token_is_refused() {
    let client = Client::new()
        .allow_origin("https://example.com")
        .expect("the origin is valid");
    for method in ["G ET", "GET\r\n", "", "TRACE", "CONNECT"] {
        let response = client.send(&request(method, "https://example.com/x"));
        assert!(
            matches!(response, Response::Failed { .. }),
            "{method:?}: {response:?}"
        );
        assert!(error(&response).contains("method"), "{method:?}");
    }
}

#[test]
fn a_response_is_read_with_its_status_and_headers() {
    let server = Server::new(&["HTTP/1.1 200 OK\r\nX-Answer: 42\r\nContent-Length: 2\r\n\r\nhi"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    let Response::Ok {
        status,
        headers,
        body,
        ..
    } = response
    else {
        panic!("the response is ok: {response:?}");
    };
    assert_eq!(status, 200);
    assert_eq!(headers.get("x-answer").map(String::as_str), Some("42"));
    assert_eq!(body, "hi");
}

#[test]
fn a_status_that_is_not_success_is_still_a_response() {
    let server =
        Server::new(&["HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\n\r\nboom"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    assert!(
        matches!(response, Response::Ok { status: 500, .. }),
        "{response:?}"
    );
}

#[test]
fn set_cookie_is_dropped_from_the_response() {
    let server = Server::new(&[
        "HTTP/1.1 200 OK\r\nSet-Cookie: session=secret\r\nX-Kept: yes\r\nContent-Length: 0\r\n\r\n",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    let Response::Ok { headers, .. } = response else {
        panic!("the response is ok: {response:?}");
    };
    assert!(!headers.contains_key("set-cookie"), "{headers:?}");
    assert_eq!(headers.get("x-kept").map(String::as_str), Some("yes"));
}

#[test]
fn a_response_larger_than_the_limit_is_not_kept() {
    let server = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .limit(2);
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
    assert!(error(&response).contains("2 bytes"), "{response:?}");
}

#[test]
fn the_client_sends_no_cookie_and_no_authorization() {
    let server = Server::new(&["HTTP/1.1 204 No Content\r\n\r\n"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    client.send(&request("GET", &format!("{}/x", server.origin)));
    let requests = server.finish();
    let head = &requests[0];
    assert!(header(head, "cookie").is_none(), "{head}");
    assert!(header(head, "authorization").is_none(), "{head}");
}

#[test]
fn a_redirect_inside_the_origin_is_followed() {
    let server = Server::new(&[
        "HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    assert_eq!(
        match response {
            Response::Ok { status, body, .. } => (status, body),
            other => panic!("the redirect is followed: {other:?}"),
        },
        (200, "done".to_owned())
    );
}

#[test]
fn a_redirect_out_of_the_origins_is_not_followed() {
    let outside = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"]);
    let inside = Server::new(&[&format!(
        "HTTP/1.1 302 Found\r\nLocation: {}/next\r\nContent-Length: 0\r\n\r\n",
        outside.origin
    )]);
    let client = Client::new()
        .allow_origin(&inside.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", inside.origin)));
    inside.finish();
    outside.finish();
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
    assert!(
        error(&response).contains("origin not allowed"),
        "{response:?}"
    );
}

#[test]
fn a_redirect_of_a_request_with_an_effect_is_unknown() {
    let outside = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"]);
    let inside = Server::new(&[&format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}/next\r\nContent-Length: 0\r\n\r\n",
        outside.origin
    )]);
    let client = Client::new()
        .allow_origin(&inside.origin)
        .expect("the origin is valid");
    let mut request = request("POST", &format!("{}/x", inside.origin));
    request.body = "text".to_owned();
    let response = client.send(&request);
    inside.finish();
    outside.finish();
    assert!(matches!(response, Response::Unknown { .. }), "{response:?}");
}

#[test]
fn a_redirect_loop_stops_at_the_limit() {
    let server = Server::new(&[
        "HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .redirects(1);
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
    assert!(error(&response).contains("redirect"), "{response:?}");
}

#[test]
fn a_post_body_is_sent_and_a_303_turns_it_into_a_get() {
    let server = Server::new(&[
        "HTTP/1.1 303 See Other\r\nLocation: /result\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("POST", &format!("{}/submit", server.origin));
    request.body = "payload".to_owned();
    let response = client.send(&request);
    let requests = server.finish();
    assert!(matches!(response, Response::Ok { .. }), "{response:?}");
    let first = &requests[0];
    assert!(first.starts_with("POST /submit "), "{first}");
    assert_eq!(header(first, "content-length").as_deref(), Some("7"));
    let second = &requests[1];
    assert!(second.starts_with("GET /result "), "{second}");
    assert!(
        header(second, "content-length").is_none_or(|l| l == "0"),
        "{second}"
    );
}

#[test]
fn a_307_keeps_the_method_and_the_body() {
    let server = Server::new(&[
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("PUT", &format!("{}/x", server.origin));
    request.body = "payload".to_owned();
    let response = client.send(&request);
    let requests = server.finish();
    assert!(matches!(response, Response::Ok { .. }), "{response:?}");
    assert!(requests[1].starts_with("PUT /again "), "{}", requests[1]);
    assert_eq!(header(&requests[1], "content-length").as_deref(), Some("7"));
}

#[test]
fn a_location_is_resolved_against_the_request() {
    let base = "https://example.com/a/b?c=1";
    for (location, expected) in [
        ("https://other.example/x", "https://other.example/x"),
        ("//other.example/x", "https://other.example/x"),
        ("/x", "https://example.com/x"),
        ("?q=2", "https://example.com/a/b?q=2"),
        ("c", "https://example.com/a/c"),
        ("./c", "https://example.com/a/c"),
        ("../c", "https://example.com/c"),
        ("/a/../b/./c", "https://example.com/b/c"),
        ("/next#f", "https://example.com/next"),
    ] {
        assert_eq!(
            resolve(base, location).as_deref(),
            Some(expected),
            "{location}"
        );
    }
    assert_eq!(
        resolve(base, "").as_deref(),
        Some("https://example.com/a/b?c=1")
    );
}

#[test]
fn a_connection_that_is_refused_is_failed_for_a_read() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("the port is free");
    let port = listener.local_addr().expect("the address is known").port();
    drop(listener);
    let origin = format!("http://127.0.0.1:{port}");
    let client = Client::new()
        .allow_origin(&origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{origin}/x")));
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
}

#[test]
fn a_connection_that_is_refused_is_failed_for_a_write_too() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("the port is free");
    let port = listener.local_addr().expect("the address is known").port();
    drop(listener);
    let origin = format!("http://127.0.0.1:{port}");
    let client = Client::new()
        .allow_origin(&origin)
        .expect("the origin is valid");
    let response = client.send(&request("POST", &format!("{origin}/x")));
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
}

#[test]
fn the_idempotency_key_is_sent() {
    let server = Server::new(&["HTTP/1.1 204 No Content\r\n\r\n"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("POST", &format!("{}/x", server.origin));
    request.idempotency_key = Some("once".to_owned());
    client.send(&request);
    let requests = server.finish();
    assert_eq!(
        header(&requests[0], "idempotency-key").as_deref(),
        Some("once"),
        "{}",
        requests[0]
    );
}

#[test]
fn a_header_of_the_program_is_sent() {
    let server = Server::new(&["HTTP/1.1 204 No Content\r\n\r\n"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("GET", &format!("{}/x", server.origin));
    request
        .headers
        .insert("X-Custom".to_owned(), "1".to_owned());
    client.send(&request);
    let requests = server.finish();
    assert_eq!(
        header(&requests[0], "x-custom").as_deref(),
        Some("1"),
        "{}",
        requests[0]
    );
}

#[test]
fn a_header_of_the_same_name_in_another_case_is_refused() {
    let client = Client::new()
        .allow_origin("https://example.com")
        .expect("the origin is valid");
    let mut request = request("GET", "https://example.com/x");
    request.headers.insert("X-Foo".to_owned(), "1".to_owned());
    request.headers.insert("x-foo".to_owned(), "2".to_owned());
    let response = client.send(&request);
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
    assert!(
        error(&response).starts_with("header not allowed"),
        "{response:?}"
    );
}

#[test]
fn a_redirect_of_a_write_to_a_location_that_is_not_a_url_is_unknown() {
    let server = Server::new(&[
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://\r\nContent-Length: 0\r\n\r\n",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("POST", &format!("{}/x", server.origin));
    request.body = "text".to_owned();
    let response = client.send(&request);
    server.finish();
    assert!(matches!(response, Response::Unknown { .. }), "{response:?}");
    assert!(error(&response).contains("is not a URL"), "{response:?}");
}

#[test]
fn a_location_with_another_scheme_is_not_a_location() {
    let server = Server::new(&[
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: ftp://example.com/x\r\nContent-Length: 0\r\n\r\n",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("PUT", &format!("{}/x", server.origin));
    request.body = "text".to_owned();
    let response = client.send(&request);
    server.finish();
    assert!(matches!(response, Response::Unknown { .. }), "{response:?}");
    assert!(error(&response).contains("is not a URL"), "{response:?}");
}

#[test]
fn a_301_of_a_put_keeps_the_method_and_the_body() {
    let server = Server::new(&[
        "HTTP/1.1 301 Moved Permanently\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
    ]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let mut request = request("PUT", &format!("{}/x", server.origin));
    request.body = "payload".to_owned();
    let response = client.send(&request);
    let requests = server.finish();
    assert!(matches!(response, Response::Ok { .. }), "{response:?}");
    assert!(requests[1].starts_with("PUT /next "), "{}", requests[1]);
    assert_eq!(header(&requests[1], "content-length").as_deref(), Some("7"));
}

#[test]
fn a_body_exactly_at_the_limit_is_kept() {
    let server = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .limit(2);
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    assert!(
        matches!(response, Response::Ok { ref body, .. } if body == "hi"),
        "{response:?}"
    );
}

#[test]
fn a_body_that_is_not_utf8_is_not_kept() {
    let server = Server::new_bytes(&[b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n\xff\xfe"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    assert!(matches!(response, Response::Failed { .. }), "{response:?}");
    assert!(error(&response).contains("UTF-8"), "{response:?}");
}

#[test]
fn duplicate_response_headers_are_joined() {
    let server =
        Server::new(&["HTTP/1.1 200 OK\r\nX-Tag: a\r\nX-Tag: b\r\nContent-Length: 0\r\n\r\n"]);
    let client = Client::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let response = client.send(&request("GET", &format!("{}/x", server.origin)));
    server.finish();
    let Response::Ok { headers, .. } = response else {
        panic!("the response is ok: {response:?}");
    };
    assert_eq!(headers.get("x-tag").map(String::as_str), Some("a, b"));
}

#[test]
fn a_port_that_is_not_a_number_below_65536_is_refused() {
    assert!(
        Client::new()
            .allow_origin("https://example.com:99999")
            .is_err()
    );
}

#[test]
fn an_origin_with_user_information_or_a_fragment_is_refused() {
    for origin in ["https://user:pass@example.com", "https://example.com#x"] {
        assert!(
            Client::new().allow_origin(origin).is_err(),
            "{origin} is not an origin"
        );
    }
}

#[test]
fn a_request_of_another_struct_is_refused() {
    let value = HostValue::Data(Value::Struct {
        name: "Other".to_owned(),
        fields: Vec::new(),
    });
    let error = Request::from_stav(value).expect_err("the struct is not a request");
    assert!(error.contains("Other"), "{error}");
}

#[test]
fn a_request_type_is_declared_to_stav() {
    let declaration = Request::declaration().expect("the type is declared");
    for field in ["id", "method", "url", "headers", "body", "idempotency_key"] {
        assert!(declaration.contains(field), "{declaration}");
    }
    assert!(declaration.contains("struct Request"), "{declaration}");
}

#[test]
fn a_response_type_is_declared_to_stav() {
    let declaration = Response::declaration().expect("the type is declared");
    for variant in ["ok", "failed", "unknown"] {
        assert!(declaration.contains(variant), "{declaration}");
    }
    assert!(declaration.contains("type Response"), "{declaration}");
}
