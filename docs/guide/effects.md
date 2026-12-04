# Requests as data

A Stav call is pure and fast, and it never reaches the network. A program that needs to talk to a service describes the requests it wants done and names the function that continues after them. The host decides whether to send them, and a file of canned responses can stand in for the host. So a program that creates something on a remote service is testable from a shell, with no server and no mock.

## The types

`caps/http` declares a request, an answer, and a reply:

```stav
struct Request {
  id:              Str
  method:          Str = "GET"
  url:             Str
  headers:         Map<Str, Str> = {}
  body:            Str = ""
  idempotency_key: Option<Str>
}

type Response =
  | ok(id: Str, status: Int, headers: Map<Str, Str>, body: Str)
  | failed(id: Str, error: Str)
  | unknown(id: Str, error: Str)

type Reply<S, T> =
  | done(result: T)
  | fetch(requests: List<Request>, state: S, next: FnName<Fn(S, List<Response>) -> Reply<S, T>>)
```

A function returns `done` when it is finished, with whatever the host expects back, or `fetch` with the requests of one round, the state to continue with, and the name of the function that continues. A request carries an `id`, unique within its round, and the continuation receives one response per id, in the order of the requests. A response is `ok` with the status, headers and body, `failed` for a request that certainly had no effect, or `unknown` for one that may have reached the server without an answer.

A host registers `caps/http` and runs the exchange with its own client. `stav call` has no host, so a program that is called from a shell declares these three types itself, as the example below does.

## An exchange

`share` creates a gist and then posts its link as an issue comment. Each step names its continuation, so the whole reply is data: a host can show it, store it and resume it.

<!-- file: share.stav -->

```stav
struct Request {
  id:              Str
  method:          Str = "GET"
  url:             Str
  headers:         Map<Str, Str> = {}
  body:            Str = ""
  idempotency_key: Option<Str>
}

type Response =
  | ok(id: Str, status: Int, headers: Map<Str, Str>, body: Str)
  | failed(id: Str, error: Str)
  | unknown(id: Str, error: Str)

type Reply<S, T> =
  | done(result: T)
  | fetch(requests: List<Request>, state: S, next: FnName<Fn(S, List<Response>) -> Reply<S, T>>)

type Share = creating(path: Str) | commenting(url: Str)

struct Gist { html_url: Str }

fn gist_url(body: Str) -> Str =
  let gist: Result<Gist, Str> = parseJson(body)
  in match gist {
    ok(value = g) => g.html_url
    err(..) => ""
  }

fn share(path: Str, text: Str) -> Reply<Share, List<Str>> =
  Reply.fetch(
    requests = [
      Request {
        id     = "gist",
        method = "POST",
        url    = "https://api.github.com/gists",
        body   = toJson({ files = { "#{path}" = { content = text } } }),
      },
    ],
    state = creating(path),
    next = created,
  )

fn created(s: Share, rs: List<Response>) -> Reply<Share, List<Str>> = match rs[0] {
  ok(status = 201, body, ..) => comment(gist_url(body))
  unknown(error, ..) => Reply.done(["the gist may exist (#{error}); check before retrying"])
  r => Reply.done(["not shared: #{describe(r)}"])
}

fn comment(url: Str) -> Reply<Share, List<Str>> =
  Reply.fetch(
    requests = [
      Request {
        id              = "comment"
        method          = "POST"
        idempotency_key = "share-#{url}"
        url             = "https://api.github.com/repos/laft-linux/laft/issues/42/comments"
        body            = toJson({ body = "Shared: #{url}" })
      }
    ],
    state = commenting(url),
    next = commented
  )

fn commented(s: Share, rs: List<Response>) -> Reply<Share, List<Str>> = match s {
  commenting(url) => match rs[0] {
    ok(status = 201, ..) => Reply.done(["shared #{url}"])
    r                    => Reply.done(["the comment failed: #{describe(r)}"])
  }
  creating(..) => Reply.done(["the exchange lost its place"])
}

fn describe(r: Response) -> Str = match r {
  ok(status, ..)     => "the server answered #{status}"
  failed(error, ..)  => error
  unknown(error, ..) => error
}
```

The first call asks for one request:

<!-- file: args.json -->

```json
["notes.md", "the text"]
```

<!-- run: call share.stav share --args args.json -->

```json
{
  "fetch": {
    "requests": [
      {
        "id": "gist",
        "method": "POST",
        "url": "https://api.github.com/gists",
        "headers": {},
        "body": "{\"files\":{\"notes.md\":{\"content\":\"the text\"}}}",
        "idempotency_key": null
      }
    ],
    "state": {
      "creating": {
        "path": "notes.md"
      }
    },
    "next": "created"
  }
}
```

The body is canonical JSON, which is what a gist is made of. `next` names the function that takes the answers to those requests.

## A fixture

`--fixture` gives the exchange its answers instead of a server. The file holds one round per element, and a round holds one response per request, in the order of the requests:

<!-- file: rounds.json -->

```json
[
  [
    {
      "ok": {
        "id": "gist",
        "status": 201,
        "headers": {},
        "body": "{\"html_url\": \"https://gist.example/abc\"}"
      }
    }
  ],
  [
    {
      "ok": {
        "id": "comment",
        "status": 201,
        "headers": {},
        "body": "{}"
      }
    }
  ]
]
```

A canned response is the canonical JSON of a variant: an object with one entry, the name of the variant and the object of its fields, or `null` for the fields of a variant without payload. The order of the fields does not matter. The command calls `share`, gets a `fetch` reply, takes the first round, calls `created` with the state and the responses, takes the second round, and prints the result of `done`:

<!-- run: call share.stav share --args args.json --fixture rounds.json -->

```json
[
  "shared https://gist.example/abc"
]
```

A round that does not answer the requests of its `fetch`, with the same ids in the same order, is an error with exit status 3, and so is a fixture that holds more rounds than the exchange takes. A canned response that does not fit the `Response` type of the continuation is [`E0824`](/reference/error-codes#e0824) from the call, with exit status 1, because the command cannot check it without that type. The command sends nothing: `Request.url` names an origin that no client of the command ever reaches.

## In a host

A host uses both ways at once. It hands the program a `fs.Dir` for the local files, and it runs the exchange the program starts. The program reads the file through the capability, inside the call, because a capability is not data and never enters the state of an exchange; the text it read becomes that state:

```stav
import "caps/fs" as fs
import "caps/http" as http

fn refresh(dir: fs.Dir, name: Str) -> http.Reply<Str, Str> =
  let text = dir.read(name)
  in http.Reply.fetch(
    requests = [http.Request { id = "toc", url = "https://example.org/toc" }],
    state = text,
    next = merge,
  )

fn merge(text: Str, rs: List<http.Response>) -> http.Reply<Str, Str> = match rs[0] {
  ok(body = body, ..) => http.Reply.done("#{text}|#{body}")
  r                   => http.Reply.done(text)
}
```

The host registers both modules, opens the directory, allows the origin the program may reach, and calls `drive` with the capability and the name:

```rust,no_run
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let source = "";
use stav::{
    Arg, CallOptions, Capability, HostBuilder, ImportRoot, Limits, MemoryLoader, Program,
    RootSpec, check,
};
use stav_caps::drive;
use stav_caps::fs::{self, Dir};
use stav_caps::http::{self, Executor};

let loader = MemoryLoader::new().with_file("app/lib.stav", source);
let mut builder = HostBuilder::new(loader);
fs::register(&mut builder);
http::register(&mut builder);
let host = builder.build()?;
let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
let checked = check(&host, &root).map_err(|d| d.to_string())?;
let program: Program = checked
    .prepare(&Limits::default())
    .map_err(|d| d.to_string())?;

let dir = Capability::new(Dir::open("./files")?);
let executor = Executor::new().allow_origin("https://example.org")?;
let value = drive(
    &program,
    "refresh",
    vec![Arg::from(dir), Arg::Value(stav::Value::Str("index.md".to_owned()))],
    &executor,
    &CallOptions::default(),
)?;
# let _ = value;
# Ok(())
# }
```

What `drive` returns is the `result` of the `done` that ends the exchange, so the host has one value and no loop of its own. `caps/http` sits behind the `http` feature of `stav-caps`, so a host that does not use it builds no HTTP client, and `caps/fs` is Linux only, because it resolves a name beneath its directory with `openat2`. The crate's tests run the same program against a local server, with both modules registered, in `crates/stav-caps/src/drive_tests.rs`.

## What a host does

A host registers `caps/http`, sets what it allows, and runs the same loop with `stav_caps::drive`, which is given a `Client` inside an `Executor`:

- The client sets `Host`, `Content-Length` and `Transfer-Encoding` itself, and refuses a request whose method or header the program may not choose, including `Authorization` and `Cookie`.
- It accepts only HTTPS, or plain HTTP for an origin the host allowed, and it reaches only the origins the host lists. A redirect is followed only to one of them.
- A credential the host registered for an origin is attached only to a request of exactly that origin, and never to a redirect to another one. The program cannot read it and cannot set it.
- The exchange runs under a budget: rounds, requests, request and response bytes, concurrency and wall time, each of which the host can change. A reply that would cross the budget ends the exchange before any request of its round is sent.
- Before a request is sent, the host can show it or ask, as it does for a capability.

A host that persists the state and the continuation can resume an exchange after a restart, with `resume`. A continuation that is gone, of another arity, or whose state type changed fails the resume instead of running with mismatched data.

## A continuation is checked

`next` holds a function name, not a closure, so the whole reply is data and nothing in it can reach the program's local values. The checker verifies that the name is a top-level function of exactly the declared type, `Fn(S, List<Response>) -> Reply<S, T>`, so a typo or a changed signature fails the check, before anything runs.
