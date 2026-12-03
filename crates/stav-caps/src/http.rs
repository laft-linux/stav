//! `caps/http`: the network as data.
//!
//! Stav has no network in the language. A program describes the requests it
//! wants done in a [`Request`], receives a [`Response`] for each, and decides
//! what to do next; the host performs the requests. This module holds those
//! two types and the [`Client`] a host uses to send one: it reaches only the
//! origins the host allowed, follows a redirect only to one of them, keeps
//! at most the number of bytes the host set, sends no cookie and, unless the
//! host allowed a plain origin, speaks HTTPS only.
//!
//! The module is behind the `http` feature, so a host that does not use it
//! builds no HTTP client.
//!
//! ```
//! use stav_caps::http::{Client, Request, Response};
//!
//! let request = Request {
//!     id: "one".to_owned(),
//!     url: "https://example.com/elsewhere".to_owned(),
//!     ..Request::default()
//! };
//! let response = Client::new().send(&request);
//! assert!(matches!(response, Response::Failed { .. }));
//! assert_eq!(response.id(), "one");
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use stav::{HostBuilder, HostValue, StavTy, StavType, Value};
use ureq::http::{HeaderMap, Method, Request as HttpRequest, Response as HttpResponse, Uri};

/// The number of response bytes kept for a program unless the host sets
/// another number.
pub const DEFAULT_LIMIT: u64 = 16 * 1024 * 1024;

/// The number of redirects followed unless the host sets another number.
pub const DEFAULT_REDIRECTS: u8 = 5;

/// The start of the error of a response whose body was larger than the limit
/// of the request. A host that sets the limit itself, as an exchange with a
/// budget does, matches this to know that the limit, and not the server, is
/// why the body is missing.
pub const TOO_LARGE: &str = "the response body is larger than the limit of";

/// The time one request may take unless the host sets another one.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A request a program wants done.
///
/// The program builds it as data, and the host decides whether and when to
/// send it. `method` defaults to `GET`, `headers` to none, and `body` to the
/// empty string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The name of the request, unique within its round.
    pub id: String,
    /// The method, an RFC 9110 token other than `TRACE` and `CONNECT`.
    pub method: String,
    /// The URL.
    pub url: String,
    /// The headers the program asks for. The client sets the rest.
    pub headers: BTreeMap<String, String>,
    /// The body.
    pub body: String,
    /// The key that makes a request with an effect safe to retry.
    pub idempotency_key: Option<String>,
}

impl Default for Request {
    /// Returns a request with no id, no URL and no body, a `GET` method,
    /// no headers and no idempotency key.
    fn default() -> Self {
        Self {
            id: String::new(),
            method: "GET".to_owned(),
            url: String::new(),
            headers: BTreeMap::new(),
            body: String::new(),
            idempotency_key: None,
        }
    }
}

impl Request {
    /// Returns whether the request had no effect if it is repeated: its
    /// method is `GET` or `HEAD`, or it carries an idempotency key.
    pub fn is_idempotent(&self) -> bool {
        matches!(self.method.as_str(), "GET" | "HEAD")
            || self
                .idempotency_key
                .as_deref()
                .is_some_and(|key| !key.is_empty())
    }
}

/// The outcome of one request.
///
/// `Ok` carries the status, the headers and the body of an answer. `Failed`
/// is a request that certainly had no effect, either because it was refused
/// before it was sent or because the connection never reached the server.
/// `Unknown` is a request that may have reached the server without an answer
/// coming back, so a program must not assume that nothing happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    /// An answer.
    Ok {
        /// The name of the request.
        id: String,
        /// The status code.
        status: i64,
        /// The headers, with lowercase names, without any `Set-Cookie`.
        headers: BTreeMap<String, String>,
        /// The body, at most the client's limit in bytes.
        body: String,
    },
    /// A request that certainly had no effect.
    Failed {
        /// The name of the request.
        id: String,
        /// Why.
        error: String,
    },
    /// A request that may have reached the server.
    Unknown {
        /// The name of the request.
        id: String,
        /// Why the answer is missing.
        error: String,
    },
}

impl Response {
    /// Returns an answer.
    pub fn ok(
        id: impl Into<String>,
        status: i64,
        headers: BTreeMap<String, String>,
        body: impl Into<String>,
    ) -> Self {
        Self::Ok {
            id: id.into(),
            status,
            headers,
            body: body.into(),
        }
    }

    /// Returns a request that certainly had no effect.
    pub fn failed(id: impl Into<String>, error: impl Into<String>) -> Self {
        Self::Failed {
            id: id.into(),
            error: error.into(),
        }
    }

    /// Returns a request that may have reached the server.
    pub fn unknown(id: impl Into<String>, error: impl Into<String>) -> Self {
        Self::Unknown {
            id: id.into(),
            error: error.into(),
        }
    }

    /// Returns the error of a response that is not `ok`, and `None` for one
    /// that is.
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Ok { .. } => None,
            Self::Failed { error, .. } | Self::Unknown { error, .. } => Some(error),
        }
    }

    /// Returns the name of the request.
    pub fn id(&self) -> &str {
        match self {
            Self::Ok { id, .. } | Self::Failed { id, .. } | Self::Unknown { id, .. } => id,
        }
    }
}

impl StavType for Request {
    fn ty() -> StavTy {
        StavTy::nominal::<Request>("Request")
    }

    fn declaration() -> Option<String> {
        Some(
            "struct Request {\n  id: Str\n  method: Str = \"GET\"\n  url: Str\n  headers: Map<Str, Str> = {}\n  body: Str = \"\"\n  idempotency_key: Option<Str>\n}\n"
                .to_owned(),
        )
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Struct { name, fields, .. }) = value else {
            return Err("expected a `Request`".to_owned());
        };
        if name != "Request" {
            return Err(format!("expected a `Request`, found `{name}`"));
        }
        let text = |name: &str| match fields.iter().find(|(key, _)| key == name) {
            Some((_, Value::Str(text))) => Ok(text.clone()),
            Some(_) => Err(format!("expected a `Str` field `{name}`")),
            None => Err(format!("expected the field `{name}`")),
        };
        let headers = match fields.iter().find(|(key, _)| key == "headers") {
            Some((_, Value::Map(entries))) => entries
                .iter()
                .map(|(key, value)| match value {
                    Value::Str(value) => Ok((key.clone(), value.clone())),
                    _ => Err("expected a `Str` header value".to_owned()),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("expected a `Map<Str, Str>` field `headers`".to_owned()),
            None => BTreeMap::new(),
        };
        let idempotency_key = match fields.iter().find(|(key, _)| key == "idempotency_key") {
            Some((_, Value::None)) => None,
            Some((_, Value::Str(key))) => Some(key.clone()),
            Some(_) => return Err("expected an `Option<Str>` field `idempotency_key`".to_owned()),
            None => None,
        };
        Ok(Self {
            id: text("id")?,
            method: text("method")?,
            url: text("url")?,
            headers,
            body: text("body")?,
            idempotency_key,
        })
    }

    fn to_stav(self) -> Result<HostValue, String> {
        let headers = self
            .headers
            .into_iter()
            .map(|(key, value)| (key, Value::Str(value)))
            .collect();
        Ok(HostValue::Data(Value::Struct {
            name: "Request".to_owned(),
            fields: vec![
                ("id".to_owned(), Value::Str(self.id)),
                ("method".to_owned(), Value::Str(self.method)),
                ("url".to_owned(), Value::Str(self.url)),
                ("headers".to_owned(), Value::Map(headers)),
                ("body".to_owned(), Value::Str(self.body)),
                (
                    "idempotency_key".to_owned(),
                    self.idempotency_key.map_or(Value::None, Value::Str),
                ),
            ],
        }))
    }
}

impl StavType for Response {
    fn ty() -> StavTy {
        StavTy::nominal::<Response>("Response")
    }

    fn declaration() -> Option<String> {
        Some(
            "type Response =\n  | ok(id: Str, status: Int, headers: Map<Str, Str>, body: Str)\n  | failed(id: Str, error: Str)\n  | unknown(id: Str, error: Str)\n"
                .to_owned(),
        )
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Variant {
            ty, name, fields, ..
        }) = value
        else {
            return Err("expected a `Response`".to_owned());
        };
        if ty != "Response" {
            return Err(format!("expected a `Response`, found `{ty}`"));
        }
        let fields = fields.unwrap_or_default();
        let text = |name: &str| match fields.iter().find(|(key, _)| key == name) {
            Some((_, Value::Str(text))) => Ok(text.clone()),
            Some(_) => Err(format!("expected a `Str` field `{name}`")),
            None => Err(format!("expected the field `{name}`")),
        };
        match name.as_str() {
            "ok" => {
                let status = match fields.iter().find(|(key, _)| key == "status") {
                    Some((_, Value::Int(status))) => *status,
                    _ => return Err("expected an `Int` field `status`".to_owned()),
                };
                let headers = match fields.iter().find(|(key, _)| key == "headers") {
                    Some((_, Value::Map(entries))) => entries
                        .iter()
                        .map(|(key, value)| match value {
                            Value::Str(value) => Ok((key.clone(), value.clone())),
                            _ => Err("expected a `Str` header value".to_owned()),
                        })
                        .collect::<Result<_, _>>()?,
                    _ => return Err("expected a `Map<Str, Str>` field `headers`".to_owned()),
                };
                Ok(Self::Ok {
                    id: text("id")?,
                    status,
                    headers,
                    body: text("body")?,
                })
            }
            "failed" => Ok(Self::Failed {
                id: text("id")?,
                error: text("error")?,
            }),
            "unknown" => Ok(Self::Unknown {
                id: text("id")?,
                error: text("error")?,
            }),
            other => Err(format!("expected a variant of `Response`, found `{other}`")),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        let variant = |name: &str, fields: Vec<(String, Value)>| {
            Ok(HostValue::Data(Value::Variant {
                ty: "Response".to_owned(),
                name: name.to_owned(),
                fields: Some(fields),
            }))
        };
        match self {
            Self::Ok {
                id,
                status,
                headers,
                body,
            } => variant(
                "ok",
                vec![
                    ("id".to_owned(), Value::Str(id)),
                    ("status".to_owned(), Value::Int(status)),
                    (
                        "headers".to_owned(),
                        Value::Map(
                            headers
                                .into_iter()
                                .map(|(key, value)| (key, Value::Str(value)))
                                .collect(),
                        ),
                    ),
                    ("body".to_owned(), Value::Str(body)),
                ],
            ),
            Self::Failed { id, error } => variant(
                "failed",
                vec![
                    ("id".to_owned(), Value::Str(id)),
                    ("error".to_owned(), Value::Str(error)),
                ],
            ),
            Self::Unknown { id, error } => variant(
                "unknown",
                vec![
                    ("id".to_owned(), Value::Str(id)),
                    ("error".to_owned(), Value::Str(error)),
                ],
            ),
        }
    }
}

/// Why a client refused an origin when the host set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// What a client sends to prove who the host is at one origin.
///
/// A program cannot see a credential and cannot set the header it becomes:
/// the client owns `Authorization`, so a program that writes it is refused.
#[derive(Clone)]
#[non_exhaustive]
pub enum Credential {
    /// `Authorization: Bearer <token>`.
    Bearer(String),
}

impl Credential {
    /// Returns a bearer token.
    pub fn bearer(token: impl Into<String>) -> Self {
        Self::Bearer(token.into())
    }

    /// Returns the value of the header the credential becomes.
    fn value(&self) -> String {
        match self {
            Self::Bearer(token) => format!("Bearer {token}"),
        }
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential(<hidden>)")
    }
}

/// A synchronous HTTP client for the origins the host allows.
///
/// Every request is checked before it is sent: its method and headers, its
/// URL, and its origin against the allow-list. A redirect is followed only
/// when the origin of its target is allowed too, and the client sends no
/// cookie and never attaches a header the program may not set.
#[derive(Clone)]
pub struct Client {
    origins: std::collections::BTreeSet<Origin>,
    credentials: BTreeMap<Origin, Credential>,
    limit: u64,
    redirects: u8,
    timeout: Duration,
    agent: Arc<OnceLock<ureq::Agent>>,
}

impl Client {
    /// Returns a client that allows no origin, keeps 16 MiB of a response
    /// body, follows five redirects and gives one request 30 seconds.
    pub fn new() -> Self {
        Self {
            origins: std::collections::BTreeSet::new(),
            credentials: BTreeMap::new(),
            limit: DEFAULT_LIMIT,
            redirects: DEFAULT_REDIRECTS,
            timeout: DEFAULT_TIMEOUT,
            agent: Arc::new(OnceLock::new()),
        }
    }

    /// Allows the origin `origin`, such as `https://api.example.com`.
    ///
    /// An origin is the scheme, the host in lowercase ASCII and the port.
    /// A host with a trailing dot, a non-ASCII name, an explicit path or a
    /// scheme other than HTTPS or HTTP is refused, so a typo is not a hole.
    ///
    /// # Errors
    ///
    /// Returns an error when `origin` is not an origin.
    pub fn allow_origin(mut self, origin: &str) -> Result<Self, Refused> {
        self.origins.insert(Origin::parse(origin)?);
        Ok(self)
    }

    /// Registers `credential` for the origin `origin`.
    ///
    /// The client sends it only to a request whose origin is exactly that
    /// one, never across a redirect to another origin, and never to a plain
    /// HTTP origin, which a credential is refused for.
    ///
    /// # Errors
    ///
    /// Returns an error when `origin` is not an origin, or is not HTTPS.
    pub fn credential(mut self, origin: &str, credential: Credential) -> Result<Self, Refused> {
        let origin = Origin::parse(origin)?;
        if origin.scheme != "https" {
            return Err(Refused(format!(
                "`{origin}` is not HTTPS, so it gets no credential"
            )));
        }
        self.credentials.insert(origin, credential);
        Ok(self)
    }

    /// Sets the number of bytes of a response body kept for a program.
    pub fn limit(mut self, bytes: u64) -> Self {
        self.limit = bytes;
        self
    }

    /// Sets the number of redirects a request follows.
    pub fn redirects(mut self, count: u8) -> Self {
        self.redirects = count;
        self
    }

    /// Sets the time one request may take.
    ///
    /// Set it before the first request: the client builds its agent once,
    /// and a later change applies to a clone that has not sent yet.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sends `request` and returns its outcome.
    ///
    /// The call never fails in Rust: a refused request, a transport error
    /// and a missing answer are all [`Response`] values, so that a program
    /// decides what a failure means.
    pub fn send(&self, request: &Request) -> Response {
        self.send_with_limit(request, self.limit)
    }

    /// Sends `request` and keeps at most `limit` bytes of the response body.
    ///
    /// A host that keeps a total of its own sets the limit per request, so
    /// that no body is buffered beyond what is left of the total. A body
    /// larger than the limit is reported with an error that starts with
    /// [`TOO_LARGE`].
    pub fn send_with_limit(&self, request: &Request, limit: u64) -> Response {
        let id = request.id.clone();
        let response = match self.hop(request, limit) {
            Ok(response) => response,
            Err(Stop::Refused(error)) => Response::failed(id.clone(), error),
            // The server may have the request, whatever its method, so only
            // `Refused` proves that nothing happened.
            Err(Stop::Lost(error) | Stop::Unreadable(error)) => {
                Response::unknown(id.clone(), error)
            }
        };
        with_id(response, id)
    }

    /// Sends the request, following the redirects it may follow, and keeps
    /// at most `limit` bytes of a response body.
    fn hop(&self, request: &Request, limit: u64) -> Result<Response, Stop> {
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|_| Stop::Refused(format!("`{}` is not a method", request.method)))?;
        if method == Method::TRACE || method == Method::CONNECT {
            return Err(Stop::Refused(format!(
                "the method `{method}` is not allowed"
            )));
        }
        let mut headers = allowed_headers(&request.headers)?;
        if let Some(key) = request
            .idempotency_key
            .as_deref()
            .filter(|key| !key.is_empty())
        {
            let value = ureq::http::HeaderValue::from_str(key).map_err(|_| {
                Stop::Refused("the idempotency key is not a header value".to_owned())
            })?;
            headers.insert("idempotency-key", value);
        }
        let mut method = method;
        let mut url = request.url.clone();
        let mut body = request.body.clone();
        let mut redirects = self.redirects;
        let mut sent = false;
        loop {
            let origin = Origin::url(&url).map_err(|stop| after_sent(stop, sent))?;
            if !self.origins.contains(&origin) {
                let error = format!("origin not allowed: `{origin}`");
                return Err(after_sent(Stop::Refused(error), sent));
            }
            sent = true;
            let hop_headers = self
                .hop_headers(&origin, &headers)
                .map_err(|stop| after_sent(stop, sent))?;
            let response = self.send_once(&method, &url, &hop_headers, &body, limit)?;
            let Some(location) = redirect(&response) else {
                return Ok(response);
            };
            if redirects == 0 {
                return Err(Stop::Lost(format!(
                    "the request exceeded the redirect limit of {}",
                    self.redirects
                )));
            }
            redirects -= 1;
            let Some(next) = resolve(&url, &location) else {
                return Err(Stop::Lost(format!("`{location}` is not a URL")));
            };
            let status = match &response {
                Response::Ok { status, .. } => *status,
                _ => 0,
            };
            // A 303 always asks for a `GET`, and a 301 or a 302 does so for
            // a `POST`; every other method keeps its method and its body, as
            // 307 and 308 always do.
            if status == 303 || (matches!(status, 301 | 302) && method == Method::POST) {
                method = Method::GET;
                body.clear();
            }
            url = next;
        }
    }

    /// Returns the headers of a request to `origin`: the program's, and the
    /// credential of that origin when it has one and the origin is HTTPS.
    fn hop_headers(&self, origin: &Origin, headers: &HeaderMap) -> Result<HeaderMap, Stop> {
        let mut hop = headers.clone();
        if origin.scheme != "https" {
            return Ok(hop);
        }
        if let Some(credential) = self.credentials.get(origin) {
            let value = ureq::http::HeaderValue::from_str(&credential.value()).map_err(|_| {
                Stop::Refused(format!(
                    "the credential of `{origin}` is not a header value"
                ))
            })?;
            hop.insert("authorization", value);
        }
        Ok(hop)
    }

    /// Sends exactly one request, without following a redirect.
    fn send_once(
        &self,
        method: &Method,
        url: &str,
        headers: &HeaderMap,
        body: &str,
        limit: u64,
    ) -> Result<Response, Stop> {
        let mut request = HttpRequest::builder()
            .method(method.clone())
            .uri(url)
            .body(body.as_bytes().to_vec())
            .map_err(|error| Stop::Refused(format!("`{url}` is not a URL: {error}")))?;
        for (name, value) in headers {
            request.headers_mut().append(name, value.clone());
        }
        let response: HttpResponse<ureq::Body> = self.agent().run(request).map_err(transport)?;
        let status = i64::from(response.status().as_u16());
        let headers = response_headers(response.headers())?;
        let location = headers.get("location").cloned();
        let mut response_body = response.into_body();
        if (300..400).contains(&status) && location.is_some() {
            return Ok(Response::ok(String::new(), status, headers, ""));
        }
        let bytes = response_body
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|error| match error {
                ureq::Error::BodyExceedsLimit(_) => {
                    Stop::Unreadable(format!("{TOO_LARGE} {limit} bytes"))
                }
                error => transport(error),
            })?;
        let body = String::from_utf8(bytes)
            .map_err(|_| Stop::Unreadable("the response body is not UTF-8".to_owned()))?;
        Ok(Response::ok(String::new(), status, headers, body))
    }

    /// Returns the agent of the client, built on the first request.
    fn agent(&self) -> &ureq::Agent {
        self.agent.get_or_init(|| {
            let config = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .max_redirects(0)
                .timeout_global(Some(self.timeout))
                .https_only(false)
                .build();
            ureq::Agent::new_with_config(config)
        })
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("origins", &self.origins)
            .field("limit", &self.limit)
            .field("redirects", &self.redirects)
            .finish_non_exhaustive()
    }
}

/// What one exchange may spend, in rounds, requests and bytes.
///
/// `drive` stops the exchange with an error naming the limit when a reply
/// would cross one of them, before it sends a request of that round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budget {
    /// The number of `fetch` replies the exchange may run.
    pub rounds: u64,
    /// The number of requests the whole exchange may send.
    pub requests: u64,
    /// The number of requests one round may hold.
    pub requests_per_round: u64,
    /// The bytes of request bodies the whole exchange may send.
    pub request_bytes: u64,
    /// The bytes of response bodies kept for the program.
    pub response_bytes: u64,
    /// The requests of one round that run at once. A value of 0 runs one,
    /// and one above 64 runs 64.
    pub concurrent: u64,
    /// The wall time of the whole exchange.
    pub time: Duration,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            rounds: 16,
            requests: 256,
            requests_per_round: 64,
            request_bytes: 4 * 1024 * 1024,
            response_bytes: 16 * 1024 * 1024,
            concurrent: 4,
            time: Duration::from_secs(60),
        }
    }
}

/// Chooses whether a request is sent: the client of an exchange, and what
/// the exchange may spend.
///
/// An executor holds the origins the client may reach, the credentials it
/// attaches, a confirmation hook that sees every request before it is sent,
/// and the [`Budget`] of one exchange. [`drive`](crate::drive::drive) runs a
/// program with it.
pub struct Executor {
    client: Client,
    confirm: Option<Confirm>,
    budget: Budget,
}

/// The hook that sees every request before it is sent, and says whether it
/// may be.
type Confirm = Box<dyn Fn(&Request) -> bool + Send + Sync>;

impl Executor {
    /// Returns an executor that reaches no origin, confirms every request
    /// and spends a default [`Budget`].
    pub fn new() -> Self {
        Self {
            client: Client::new(),
            confirm: None,
            budget: Budget::default(),
        }
    }

    /// Allows the origin `origin`, as [`Client::allow_origin`] does.
    ///
    /// # Errors
    ///
    /// Returns an error when `origin` is not an origin.
    pub fn allow_origin(mut self, origin: &str) -> Result<Self, Refused> {
        self.client = self.client.clone().allow_origin(origin)?;
        Ok(self)
    }

    /// Registers `credential` for the origin `origin`, as
    /// [`Client::credential`] does.
    ///
    /// # Errors
    ///
    /// Returns an error when `origin` is not an HTTPS origin.
    pub fn credential(mut self, origin: &str, credential: Credential) -> Result<Self, Refused> {
        self.client = self.client.clone().credential(origin, credential)?;
        Ok(self)
    }

    /// Sets the hook that sees every request before it is sent. A request it
    /// refuses is reported as failed, with `the host did not confirm the
    /// request`, and is not sent.
    pub fn confirm<F>(mut self, confirm: F) -> Self
    where
        F: Fn(&Request) -> bool + Send + Sync + 'static,
    {
        self.confirm = Some(Box::new(confirm));
        self
    }

    /// Sets the budget of one exchange.
    pub fn budget(mut self, budget: Budget) -> Self {
        self.budget = budget;
        self
    }

    /// Returns the client of the exchange.
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// Returns the budget of the exchange.
    pub(crate) fn limits(&self) -> &Budget {
        &self.budget
    }

    /// Returns whether the host lets `request` be sent.
    pub(crate) fn confirmed(&self, request: &Request) -> bool {
        match &self.confirm {
            Some(confirm) => confirm(request),
            None => true,
        }
    }
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Executor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Executor")
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

/// The program of `caps/http`: the type of a reply and its continuations.
const REPLY: &str = "type Reply<S, T> =\n  | done(result: T)\n  | fetch(requests: List<Request>, state: S, next: FnName<Fn(S, List<Response>) -> Reply<S, T>>)\n";

/// Registers the `caps/http` module: the three types, and no capability.
///
/// The network is data, so the module declares what a request and a response
/// are and nothing that could send one. A host sends a request with a
/// [`Client`], after confirming it as it chooses.
pub fn register(host: &mut HostBuilder) {
    host.module("caps/http")
        .version("1.0.0")
        .source(REPLY)
        .ty::<Request>()
        .ty::<Response>();
}

/// Why a request stopped before it produced a response.
#[derive(Debug)]
enum Stop {
    /// Refused before anything was sent.
    Refused(String),
    /// Interrupted after it may have been sent.
    Lost(String),
    /// Answered, but the answer cannot be kept.
    Unreadable(String),
}

/// An origin: a scheme, a host in lowercase ASCII and a port.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Origin {
    scheme: String,
    host: String,
    port: u16,
}

impl Origin {
    /// Parses `origin` as an origin and nothing else.
    fn parse(origin: &str) -> Result<Self, Refused> {
        let uri =
            Uri::from_str(origin).map_err(|_| Refused(format!("`{origin}` is not an origin")))?;
        if origin.contains('#') {
            return Err(Refused(format!(
                "`{origin}` is not an origin: it has a fragment"
            )));
        }
        if uri
            .authority()
            .is_some_and(|authority| authority.as_str().contains('@'))
        {
            return Err(Refused(format!(
                "`{origin}` is not an origin: it has user information"
            )));
        }
        if uri.path() != "/" || uri.query().is_some() {
            return Err(Refused(format!(
                "`{origin}` is not an origin: it has a path or a query"
            )));
        }
        Self::of(&uri, origin)
    }

    /// Parses the origin of the URL `url`.
    fn url(url: &str) -> Result<Self, Stop> {
        let uri = Uri::from_str(url).map_err(|_| Stop::Refused(format!("`{url}` is not a URL")))?;
        if uri
            .authority()
            .is_some_and(|authority| authority.as_str().contains('@'))
        {
            return Err(Stop::Refused(format!("`{url}` carries user information")));
        }
        Self::of(&uri, url).map_err(|error| Stop::Refused(error.to_string()))
    }

    /// Returns the origin of `uri`, which `text` names in the error.
    fn of(uri: &Uri, text: &str) -> Result<Self, Refused> {
        let scheme = match uri.scheme_str() {
            Some("https") => "https",
            Some("http") => "http",
            Some(other) => {
                return Err(Refused(format!(
                    "`{text}` is not an HTTP or HTTPS URL, but `{other}`"
                )));
            }
            None => return Err(Refused(format!("`{text}` has no scheme"))),
        };
        let host = uri
            .host()
            .ok_or_else(|| Refused(format!("`{text}` has no host")))?;
        if !host.is_ascii() {
            return Err(Refused(format!(
                "`{text}` has a host that is not ASCII: write an IDNA name in its `xn--` form"
            )));
        }
        if host.ends_with('.') {
            return Err(Refused(format!("`{text}` has a host that ends in a dot")));
        }
        let default = if scheme == "https" { 443 } else { 80 };
        let port = match uri.port() {
            Some(port) => port.as_u16(),
            None if has_port(uri) => {
                return Err(Refused(format!(
                    "`{text}` has a port that is not a number below 65536"
                )));
            }
            None => default,
        };
        Ok(Self {
            scheme: scheme.to_owned(),
            host: host.to_ascii_lowercase(),
            port,
        })
    }
}

/// Returns whether the authority of `uri` writes a port, even one that does
/// not fit a `u16` and that the port of a [`Uri`] therefore does not report.
fn has_port(uri: &Uri) -> bool {
    let Some(authority) = uri.authority() else {
        return false;
    };
    let authority = authority.as_str();
    match authority.rfind(']') {
        Some(end) => !authority[end + 1..].is_empty(),
        None => authority.contains(':'),
    }
}

/// Returns `stop` as a refusal before a request was sent and a loss after
/// one was.
fn after_sent(stop: Stop, sent: bool) -> Stop {
    match (stop, sent) {
        (Stop::Refused(error), true) => Stop::Lost(error),
        (stop, _) => stop,
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}", self.scheme, self.host)?;
        if (self.scheme == "https" && self.port != 443)
            || (self.scheme == "http" && self.port != 80)
        {
            write!(f, ":{}", self.port)?;
        }
        Ok(())
    }
}

/// The headers the program may set, checked against the ones the client
/// owns and against the rules of an HTTP field.
fn allowed_headers(headers: &BTreeMap<String, String>) -> Result<HeaderMap, Stop> {
    let mut allowed = HeaderMap::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if forbidden(&lower) {
            return Err(Stop::Refused(format!("header not allowed: `{name}`")));
        }
        if allowed.contains_key(lower.as_str()) {
            return Err(Stop::Refused(format!(
                "header not allowed: `{name}` repeats a header of another case"
            )));
        }
        let header = ureq::http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            Stop::Refused(format!("header not allowed: `{name}` is not a header name"))
        })?;
        if value.contains(['\r', '\n', '\0']) {
            return Err(Stop::Refused(format!(
                "header not allowed: the value of `{name}` has a line break or a NUL"
            )));
        }
        let value = ureq::http::HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| Stop::Refused(format!("header not allowed: `{name}`")))?;
        allowed.append(header, value);
    }
    Ok(allowed)
}

/// Returns whether the client owns the header `name`, which is lowercase.
fn forbidden(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "keep-alive"
            | "te"
            | "trailer"
            | "upgrade"
            | "authorization"
            | "cookie"
            | "idempotency-key"
    ) || name.starts_with("proxy-")
}

/// Returns the headers of a response, with lowercase names, repeated values
/// joined and `Set-Cookie` dropped.
fn response_headers(headers: &HeaderMap) -> Result<BTreeMap<String, String>, Stop> {
    let mut kept: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in headers {
        let name = name.as_str().to_ascii_lowercase();
        if name == "set-cookie" {
            continue;
        }
        let value = match value.to_str() {
            Ok(value) => value.to_owned(),
            Err(_) => {
                return Err(Stop::Unreadable(format!(
                    "the response header `{name}` is not UTF-8"
                )));
            }
        };
        match kept.get_mut(&name) {
            Some(joined) => {
                joined.push_str(", ");
                joined.push_str(&value);
            }
            None => {
                kept.insert(name, value);
            }
        }
    }
    Ok(kept)
}

/// Returns the `Location` of a redirect response, or `None` when `response`
/// is not a redirect.
fn redirect(response: &Response) -> Option<String> {
    let Response::Ok {
        status, headers, ..
    } = response
    else {
        return None;
    };
    if !(300..400).contains(status) {
        return None;
    }
    headers.get("location").cloned()
}

/// Resolves `location` against `base`, or returns `None` when the result is
/// not a URL.
fn resolve(base: &str, location: &str) -> Option<String> {
    let location = location.split('#').next().unwrap_or("");
    if location.is_empty() {
        return Some(base.to_owned());
    }
    if let Some(scheme) = absolute_scheme(location) {
        return (scheme == "http" || scheme == "https").then(|| location.to_owned());
    }
    let base = Uri::from_str(base).ok()?;
    let scheme = base.scheme_str()?;
    let authority = base.authority()?.as_str().to_owned();
    if let Some(rest) = location.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    let path = base.path();
    if location.starts_with('?') {
        return Some(format!("{scheme}://{authority}{path}{location}"));
    }
    let joined = if location.starts_with('/') {
        normalize(location)
    } else {
        let directory = match path.rfind('/') {
            Some(index) => &path[..=index],
            None => "/",
        };
        normalize(&format!("{directory}{location}"))
    };
    Some(format!("{scheme}://{authority}{joined}"))
}

/// Returns the scheme of `text` when it starts with one, as RFC 3986 writes
/// it: a letter, then letters, digits, `+`, `-` and `.`, then a colon.
fn absolute_scheme(text: &str) -> Option<String> {
    let colon = text.find(':')?;
    let scheme = &text[..colon];
    let mut characters = scheme.chars();
    if !characters.next()?.is_ascii_alphabetic() {
        return None;
    }
    characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.'))
        .then(|| scheme.to_ascii_lowercase())
}

/// Removes the `.` and `..` segments of `path`, which may carry a query.
fn normalize(path: &str) -> String {
    let (path, query) = match path.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (path, None),
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "." => {}
            ".." => {
                segments.pop();
            }
            segment => segments.push(segment),
        }
    }
    let mut normalized = segments.join("/");
    if !normalized.starts_with('/') {
        normalized.insert(0, '/');
    }
    if let Some(query) = query {
        normalized.push('?');
        normalized.push_str(query);
    }
    normalized
}

/// Returns why a request stopped, from the error ureq gave.
fn transport(error: ureq::Error) -> Stop {
    let never_arrived = match &error {
        ureq::Error::HostNotFound => true,
        ureq::Error::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::NotFound
                | std::io::ErrorKind::AddrNotAvailable
                | std::io::ErrorKind::PermissionDenied
        ),
        _ => false,
    };
    if never_arrived {
        Stop::Refused(error.to_string())
    } else {
        Stop::Lost(error.to_string())
    }
}

/// Returns `response` with `id` as the id of its request.
fn with_id(response: Response, id: String) -> Response {
    match response {
        Response::Ok {
            status,
            headers,
            body,
            ..
        } => Response::Ok {
            id,
            status,
            headers,
            body,
        },
        Response::Failed { error, .. } => Response::Failed { id, error },
        Response::Unknown { error, .. } => Response::Unknown { id, error },
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
