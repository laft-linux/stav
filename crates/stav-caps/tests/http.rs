//! The HTTP types through a program: a program builds a request, matches a
//! response, and gets a type error for a request that does not fit.

#![cfg(feature = "http")]

use stav::{
    CallOptions, Host, HostBuilder, ImportRoot, Limits, MemoryLoader, Program, RootSpec, check,
};
use stav_caps::http::{self, Response};

/// The programs of these tests.
const LIBRARY: &str = "import \"caps/http\" as http\n\n\
                       fn make() -> http.Request = http.Request { id = \"one\", url = \"https://e.com/x\" }\n\n\
                       fn describe(response: http.Response) -> Str = match response {\n\
                         ok(status = status, body = body, ..) => \"ok #{status} #{body}\",\n\
                         failed(error = error, ..) => \"failed #{error}\",\n\
                         unknown(error = error, ..) => \"unknown #{error}\",\n\
                       }\n\n\
                       fn answer() -> http.Response = http.Response.ok(id = \"two\", status = 204, headers = {}, body = \"\")\n";

/// Returns the prepared program, with `caps/http` registered.
fn program() -> Program {
    let loader = MemoryLoader::new().with_file("app/lib.stav", LIBRARY);
    let mut builder = HostBuilder::new(loader);
    http::register(&mut builder);
    let host: Host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate")
}

#[test]
fn a_program_builds_a_request_with_the_declared_defaults() {
    let program = program();
    let make = program
        .function::<(), http::Request>("make")
        .expect("`make` takes nothing");
    let request = make
        .call(&CallOptions::default(), ())
        .expect("the request is made");
    assert_eq!(request.id, "one");
    assert_eq!(request.method, "GET");
    assert_eq!(request.url, "https://e.com/x");
    assert_eq!(request.body, "");
    assert_eq!(request.idempotency_key, None);
}

#[test]
fn a_program_matches_every_variant_of_a_response() {
    let program = program();
    let describe = program
        .function::<(Response,), String>("describe")
        .expect("`describe` takes a `Response`");
    for (response, expected) in [
        (
            Response::ok("a", 200, Default::default(), "hi"),
            "ok 200 hi",
        ),
        (Response::failed("a", "no route"), "failed no route"),
        (Response::unknown("a", "timed out"), "unknown timed out"),
    ] {
        assert_eq!(
            describe
                .call(&CallOptions::default(), (response,))
                .expect("the response is described"),
            expected
        );
    }
}

#[test]
fn a_program_builds_a_response_of_a_variant() {
    let program = program();
    let answer = program
        .function::<(), Response>("answer")
        .expect("`answer` takes nothing");
    assert_eq!(
        answer
            .call(&CallOptions::default(), ())
            .expect("the answer is made"),
        Response::ok("two", 204, Default::default(), "")
    );
}

#[test]
fn a_request_without_its_url_does_not_check() {
    let loader = MemoryLoader::new().with_file(
        "app/lib.stav",
        "import \"caps/http\" as http\n\nfn bare() -> http.Request = http.Request { id = \"one\" }\n",
    );
    let mut builder = HostBuilder::new(loader);
    http::register(&mut builder);
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let diagnostics = check(&host, &root).expect_err("the URL is not set");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0801", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("url"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_response_field_carries_its_data() {
    let program = program();
    let describe = program
        .function::<(Response,), String>("describe")
        .expect("`describe` takes a `Response`");
    let response = Response::Ok {
        id: "a".to_owned(),
        status: 201,
        headers: [("x".to_owned(), "1".to_owned())].into_iter().collect(),
        body: "made".to_owned(),
    };
    assert_eq!(
        describe
            .call(&CallOptions::default(), (response,))
            .expect("the response is described"),
        "ok 201 made"
    );
}

#[test]
fn a_continuation_that_names_no_function_fails_the_check() {
    let loader = MemoryLoader::new().with_file(
        "app/lib.stav",
        "import \"caps/http\" as http\n\n         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [], state = 0, next = missing)\n",
    );
    let mut builder = HostBuilder::new(loader);
    http::register(&mut builder);
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let diagnostics = check(&host, &root).expect_err("`missing` is not a function");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0445", "{diagnostics}");
}

#[test]
fn a_continuation_of_another_type_fails_the_check() {
    let loader = MemoryLoader::new().with_file(
        "app/lib.stav",
        "import \"caps/http\" as http\n\n         fn start() -> http.Reply<Int, Str> = http.Reply.fetch(requests = [], state = 0, next = later)\n\n         fn later(s: Int, rs: List<Str>) -> http.Reply<Int, Str> = http.Reply.done(\"ok\")\n",
    );
    let mut builder = HostBuilder::new(loader);
    http::register(&mut builder);
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let diagnostics = check(&host, &root).expect_err("`later` takes the wrong list");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0445", "{diagnostics}");
}

#[test]
fn a_host_builds_a_budget_with_a_struct_literal() {
    let budget = stav_caps::http::Budget {
        rounds: 3,
        ..stav_caps::http::Budget::default()
    };
    assert_eq!(budget.rounds, 3);
    let executor = stav_caps::http::Executor::new().budget(budget);
    assert!(format!("{executor:?}").contains("rounds"));
}
