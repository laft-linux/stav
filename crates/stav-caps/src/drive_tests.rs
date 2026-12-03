//! Tests of the exchange driver.

use stav::{
    CallOptions, CancelToken, Host, HostBuilder, ImportRoot, Limits, MemoryLoader, Program,
    RootSpec, Value, check,
};

use crate::http::{Budget, Credential, Executor};
use crate::test_http::Server;

use super::*;

/// Returns the prepared program of `source`.
fn program(source: &str) -> Program {
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let mut builder = HostBuilder::new(loader);
    crate::http::register(&mut builder);
    let host: Host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate")
}

/// Returns the error of a drive that must fail.
fn failure(result: Result<Value, DriveError>) -> DriveError {
    result.expect_err("the exchange stops")
}

#[test]
fn a_round_without_requests_ends_at_done() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [], state = 1, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"done #{s} #{len(rs)}\")\n",
    );
    let executor = Executor::new();
    let value = drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    )
    .expect("the exchange runs");
    assert_eq!(value, Value::Str("done 1 0".to_owned()));
}

#[test]
fn a_request_is_sent_and_its_response_reaches_the_continuation() {
    let server = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi"]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{}/x\" }}], state = 1, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = match rs[0] {{ ok(body = body, ..) => http.Reply.done(body), r => http.Reply.done(\"no answer\") }}\n",
        server.origin
    );
    let program = program(&source);
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let value = drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    )
    .expect("the exchange runs");
    let requests = server.finish();
    assert_eq!(value, Value::Str("hi".to_owned()));
    assert_eq!(requests.len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_host_passes_a_directory_and_drives_the_exchange_it_starts() {
    use stav::{Arg, Capability};

    use crate::fs::Dir;
    use crate::test_tree::Tree;

    let tree = Tree::new("drive-capability");
    tree.write("notes.md", "the notes");
    let server = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\ntoc"]);
    let source = format!(
        "import \"caps/fs\" as fs\n\
         import \"caps/http\" as http\n\n\
         fn refresh(dir: fs.Dir, name: Str) -> http.Reply<Str, Str> =\n\
           let text = dir.read(name)\n\
           in http.Reply.fetch(\n\
             requests = [http.Request {{ id = \"toc\", url = \"{}/toc\" }}],\n\
             state = text,\n\
             next = merge)\n\n\
         fn merge(text: Str, rs: List<http.Response>) -> http.Reply<Str, Str> = match rs[0] {{\n\
           ok(body = body, ..) => http.Reply.done(\"#{{text}}|#{{body}}\"),\n\
           r => http.Reply.done(text),\n\
         }}\n",
        server.origin
    );
    let loader = MemoryLoader::new().with_file("app/lib.stav", &source);
    let mut builder = HostBuilder::new(loader);
    crate::http::register(&mut builder);
    crate::fs::register(&mut builder);
    let host: Host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let dir = Capability::new(Dir::open(tree.path()).expect("the tree opens"));
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let value = drive(
        &program,
        "refresh",
        vec![
            Arg::from(dir),
            Arg::Value(Value::Str("notes.md".to_owned())),
        ],
        &executor,
        &CallOptions::default(),
    );
    let requests = server.finish();
    let value = value.expect("the exchange runs");
    assert_eq!(value, Value::Str("the notes|toc".to_owned()));
    assert_eq!(requests.len(), 1);
}

#[test]
fn an_exchange_that_keeps_fetching_stops_at_the_round_limit() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [], state = 0, next = again)\n\n\
         fn again(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.fetch(requests = [], state = s, next = again)\n",
    );
    let executor = Executor::new().budget(Budget {
        rounds: 3,
        ..Budget::default()
    });
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    assert!(
        matches!(&error, DriveError::Budget(limit) if limit.contains('3')),
        "{error}"
    );
}

#[test]
fn two_requests_of_one_round_with_one_id_are_refused() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request { id = \"a\", url = \"https://e.com/x\" }, http.Request { id = \"a\", url = \"https://e.com/y\" }], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let executor = Executor::new();
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    assert!(
        matches!(&error, DriveError::Reply(message) if message.contains("`a`")),
        "{error}"
    );
}

#[test]
fn a_round_of_more_requests_than_the_budget_allows_is_refused() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request { id = \"a\", url = \"https://e.com/x\" }, http.Request { id = \"b\", url = \"https://e.com/y\" }], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let executor = Executor::new().budget(Budget {
        requests_per_round: 1,
        ..Budget::default()
    });
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    assert!(
        matches!(&error, DriveError::Budget(limit) if limit.contains('1')),
        "{error}"
    );
}

#[test]
fn more_request_bytes_than_the_budget_allows_stop_the_exchange() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request { id = \"a\", url = \"https://e.com/x\", body = \"0123456789\" }], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let executor = Executor::new().budget(Budget {
        request_bytes: 5,
        ..Budget::default()
    });
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    assert!(
        matches!(&error, DriveError::Budget(limit) if limit.contains("bytes")),
        "{error}"
    );
}

#[test]
fn more_response_bytes_than_the_budget_allows_stop_the_exchange() {
    let server = Server::new(&["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789"]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{}/x\" }}], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
        server.origin
    );
    let program = program(&source);
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .budget(Budget {
            response_bytes: 5,
            ..Budget::default()
        });
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    server.finish();
    assert!(
        matches!(&error, DriveError::Budget(limit) if limit.contains('5')),
        "{error}"
    );
}

#[test]
fn a_request_the_host_does_not_confirm_is_not_sent() {
    let server = Server::new(&[]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{}/x\" }}], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = match rs[0] {{ failed(error = error, ..) => http.Reply.done(error), r => http.Reply.done(\"sent\") }}\n",
        server.origin
    );
    let program = program(&source);
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .confirm(|_| false);
    let value = drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    )
    .expect("the exchange runs");
    assert_eq!(
        value,
        Value::Str("the host did not confirm the request".to_owned())
    );
    assert!(server.finish().is_empty());
}

#[test]
fn a_resumed_continuation_that_does_not_fit_is_e0825() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn one(s: Int) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n\n\
         fn wrong(s: Int, rs: List<Str>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    for next in ["missing", "one", "wrong"] {
        let error = failure(resume(
            &program,
            next,
            Value::Int(0),
            Vec::new(),
            &Executor::new(),
            &CallOptions::default(),
        ));
        assert!(
            matches!(&error, DriveError::Continuation(_)) && error.to_string().contains("E0825"),
            "{next}: {error}"
        );
    }
}

#[test]
fn a_continuation_of_the_right_type_runs() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"resumed #{s} #{len(rs)}\")\n",
    );
    let value = resume(
        &program,
        "step",
        Value::Int(7),
        Vec::new(),
        &Executor::new(),
        &CallOptions::default(),
    )
    .expect("the continuation runs");
    assert_eq!(value, Value::Str("resumed 7 0".to_owned()));
}

#[test]
fn a_value_that_is_not_a_reply_stops_the_exchange() {
    let program = program("fn start() -> Str = \"not a reply\"\n");
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &Executor::new(),
        &CallOptions::default(),
    ));
    assert!(matches!(error, DriveError::Reply(_)), "{error}");
}

#[test]
fn an_entry_that_is_not_there_is_reported() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let error = failure(drive(
        &program,
        "gone",
        Vec::new(),
        &Executor::new(),
        &CallOptions::default(),
    ));
    assert!(matches!(error, DriveError::Entry(_)), "{error}");
}

#[test]
fn a_credential_hides_its_token() {
    let credential = Credential::bearer("secret");
    assert!(!format!("{credential:?}").contains("secret"));
}

#[test]
fn a_cancelled_exchange_does_not_start() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let token = CancelToken::new();
    token.cancel();
    let mut options = CallOptions::default();
    options.cancel = Some(&token);
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &Executor::new(),
        &options,
    ));
    assert!(matches!(error, DriveError::Cancelled), "{error}");
}

#[test]
fn two_responses_with_bodies_in_one_round_are_both_kept() {
    let server = Server::new(&[
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\na",
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nb",
    ]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{origin}/a\" }}, http.Request {{ id = \"b\", url = \"{origin}/b\" }}], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = match rs[0] {{ ok(body = first, ..) => match rs[1] {{ ok(body = second, ..) => http.Reply.done(\"#{{first}}#{{second}}\"), r => http.Reply.done(\"no answer\") }}, r => http.Reply.done(\"no answer\") }}\n",
        origin = server.origin
    );
    let program = program(&source);
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid");
    let value = drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    )
    .expect("the exchange runs");
    // The two requests run at once, so the server answers the first
    // connection it accepts; both bodies are kept, in request order.
    let Value::Str(order) = value else {
        panic!("the exchange returns a string: {value:?}");
    };
    assert!(order == "ab" || order == "ba", "{order}");
    assert_eq!(server.finish().len(), 2);
}

#[test]
fn two_response_bodies_that_fit_the_budget_are_kept() {
    let server = Server::new(&[
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n12",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n34",
    ]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{origin}/a\" }}, http.Request {{ id = \"b\", url = \"{origin}/b\" }}], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"#{{len(rs)}}\"),\n",
        origin = server.origin
    );
    let program = program(&source);
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .budget(Budget {
            response_bytes: 4,
            ..Budget::default()
        });
    let value = drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    )
    .expect("the exchange runs");
    assert_eq!(value, Value::Str("2".to_owned()));
    server.finish();
}

#[test]
fn the_total_requests_of_an_exchange_stop_at_the_limit() {
    let server = Server::new(&[
        "HTTP/1.1 204 No Content\r\n\r\n",
        "HTTP/1.1 204 No Content\r\n\r\n",
    ]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{origin}/a\" }}], state = 0, next = second)\n\n\
         fn second(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"b\", url = \"{origin}/b\" }}], state = 0, next = third)\n\n\
         fn third(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"c\", url = \"{origin}/c\" }}], state = 0, next = third)\n",
        origin = server.origin
    );
    let program = program(&source);
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .budget(Budget {
            requests: 2,
            ..Budget::default()
        });
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    assert_eq!(server.finish().len(), 2);
    assert!(
        matches!(&error, DriveError::Budget(limit) if limit.contains('2')),
        "{error}"
    );
}

#[test]
fn an_exchange_stops_at_the_wall_time() {
    let program = program(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let executor = Executor::new().budget(Budget {
        time: std::time::Duration::ZERO,
        ..Budget::default()
    });
    let error = failure(drive(
        &program,
        "start",
        Vec::new(),
        &executor,
        &CallOptions::default(),
    ));
    assert!(
        matches!(&error, DriveError::Budget(limit) if limit.contains("longer than")),
        "{error}"
    );
}

#[test]
fn a_cancellation_from_the_confirmation_hook_stops_the_exchange() {
    let server = Server::new(&[]);
    let source = format!(
        "import \"caps/http\" as http\n\n\
         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [http.Request {{ id = \"a\", url = \"{}/x\" }}], state = 0, next = step)\n\n\
         fn step(s: Int, rs: List<http.Response>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
        server.origin
    );
    let program = program(&source);
    let token = CancelToken::new();
    let handle = token.clone();
    let executor = Executor::new()
        .allow_origin(&server.origin)
        .expect("the origin is valid")
        .confirm(move |_| {
            handle.cancel();
            true
        });
    let mut options = CallOptions::default();
    options.cancel = Some(&token);
    let error = failure(drive(&program, "start", Vec::new(), &executor, &options));
    assert!(matches!(error, DriveError::Cancelled), "{error}");
    assert!(server.finish().is_empty());
}

#[test]
fn a_reply_that_does_not_fit_is_reported() {
    fn variant(name: &str, fields: Vec<(String, Value)>) -> Value {
        Value::Variant {
            ty: "Reply<Int, Str>".to_owned(),
            name: name.to_owned(),
            fields: Some(fields),
        }
    }
    let cases = [
        (variant("done", Vec::new()), "result"),
        (variant("fetch", Vec::new()), "requests"),
        (
            variant(
                "fetch",
                vec![("requests".to_owned(), Value::List(Vec::new()))],
            ),
            "state",
        ),
        (
            variant(
                "fetch",
                vec![
                    ("requests".to_owned(), Value::List(Vec::new())),
                    ("state".to_owned(), Value::Int(0)),
                ],
            ),
            "next",
        ),
        (variant("other", Vec::new()), "other"),
        (Value::Int(0), "not a `Reply`"),
    ];
    for (value, expected) in cases {
        let error = match super::reply(value) {
            Ok(_) => panic!("the reply fits"),
            Err(error) => error,
        };
        assert!(error.to_string().contains(expected), "{expected}: {error}");
    }
}
