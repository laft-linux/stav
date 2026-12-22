use super::*;

fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

fn read_all(input: &str) -> Vec<String> {
    let mut reader = Reader::new(input.as_bytes());
    let mut found = Vec::new();
    while let Some(incoming) = reader.next().expect("the input is readable") {
        found.push(match incoming {
            Incoming::Message(value) => value["id"].to_string(),
            Incoming::Malformed => "malformed".to_owned(),
            Incoming::Framing(reason) => format!("framing: {reason}"),
            Incoming::Fetched(url, _) => format!("fetched: {url}"),
            Incoming::Closed => "closed".to_owned(),
        });
    }
    found
}

#[test]
fn frames_are_read_in_order_with_other_headers() {
    let input = format!(
        "Content-Type: application/vscode-jsonrpc\r\n{}{}",
        frame(r#"{"id":1}"#),
        frame(r#"{"id":2}"#)
    );
    assert_eq!(read_all(&input), ["1", "2"]);
}

#[test]
fn a_bad_length_is_reported_and_the_next_frame_is_read() {
    let input = format!(
        "Content-Length: abc\r\n\r\n{{\"id\":1}}\r\n{}",
        frame(r#"{"id":2}"#)
    );
    assert_eq!(
        read_all(&input),
        ["framing: the Content-Length header is not a number", "2"]
    );
}

#[test]
fn a_frame_without_a_length_is_reported_and_its_body_skipped() {
    let input = format!("\r\n{{\"id\":1}}{}", frame(r#"{"id":2}"#));
    assert_eq!(
        read_all(&input),
        ["framing: a frame has no Content-Length header", "2"]
    );
}

#[test]
fn a_header_that_is_not_utf8_is_reported() {
    let mut input = b"Content-Length: 8\xff\r\n\r\n{\"id\":1}".to_vec();
    input.extend_from_slice(frame(r#"{"id":2}"#).as_bytes());
    let mut reader = Reader::new(input.as_slice());
    let first = reader.next().expect("readable").expect("a frame");
    assert!(
        matches!(first, Incoming::Framing("a header is not UTF-8")),
        "{first:?}"
    );
    let second = reader.next().expect("readable").expect("a frame");
    assert!(
        matches!(second, Incoming::Message(ref v) if v["id"] == 2),
        "{second:?}"
    );
}

#[test]
fn a_body_over_the_limit_is_skipped_without_being_kept() {
    let body = " ".repeat(MAX_BODY + 1);
    let input = format!("{}{}", frame(&body), frame(r#"{"id":2}"#));
    assert_eq!(
        read_all(&input),
        ["framing: the message is larger than 64 MiB", "2"]
    );
}

#[test]
fn a_body_that_is_not_json_is_malformed() {
    assert_eq!(read_all(&frame("{")), ["malformed"]);
}
