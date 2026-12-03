//! Driving a program through its `caps/http` exchanges.
//!
//! A program that talks to the network does not call it: it returns a
//! `Reply` that names the requests it wants and the function that continues
//! after them. [`drive`] runs that loop with an [`Executor`]: it calls the
//! entry function, sends the requests of a `fetch` reply, calls the named
//! continuation with the responses, and stops at `done`, at the budget, or
//! at cancellation. The host decides everything that leaves the machine.

use std::collections::BTreeSet;
use std::thread;
use std::time::Instant;

use stav::{
    Arg, CallOptions, Diagnostic, Diagnostics, HostValue, LookupError, Param, Program, Signature,
    Span, StavType, Value,
};

use crate::http::{Executor, Request, Response, TOO_LARGE};

/// Runs the exchange that the function `entry` of `program` starts.
///
/// `args` are the arguments of the entry call, and `options` are the limits,
/// deadline and cancellation of every call the exchange makes. The exchange
/// returns the result of the `done` reply, or stops with an error that names
/// the limit it crossed, the cancellation, or the call that failed.
///
/// # Errors
///
/// Returns [`DriveError`] when the entry function does not exist, a call
/// fails, a reply is not a `Reply`, a continuation no longer fits, a budget
/// limit stops the exchange, or the call is cancelled.
pub fn drive(
    program: &Program,
    entry: &str,
    args: Vec<Arg>,
    executor: &Executor,
    options: &CallOptions<'_>,
) -> Result<Value, DriveError> {
    run(executor, program, Start::entry(entry, args), options)
}

/// Resumes an exchange from a continuation a host persisted, with the state
/// it persisted and the responses it collected.
///
/// The continuation is resolved again against `program`, so a function that
/// no longer exists, that takes another number of parameters, or whose
/// second parameter is not `List<Response>`, fails with `E0825` instead of
/// running with mismatched state. The type of the state itself is checked
/// by the call, which reports a value that does not fit as `E0824`.
///
/// # Errors
///
/// Returns [`DriveError`], as [`drive`] does.
pub fn resume(
    program: &Program,
    next: &str,
    state: Value,
    responses: Vec<Response>,
    executor: &Executor,
    options: &CallOptions<'_>,
) -> Result<Value, DriveError> {
    let responses = responses_value(&responses)?;
    let args = vec![Arg::Value(state), Arg::Value(responses)];
    run(executor, program, Start::continuation(next, args), options)
}

/// The call that starts or continues an exchange.
struct Start {
    /// The function to call.
    address: String,
    /// Its arguments.
    args: Vec<Arg>,
    /// Whether it is a continuation, whose absence is `E0825`.
    continuation: bool,
}

impl Start {
    /// Returns the call of the entry function `entry`.
    fn entry(entry: &str, args: Vec<Arg>) -> Self {
        Self {
            address: entry.to_owned(),
            args,
            continuation: false,
        }
    }

    /// Returns the call of the continuation `next`.
    fn continuation(next: &str, args: Vec<Arg>) -> Self {
        Self {
            address: next.to_owned(),
            args,
            continuation: true,
        }
    }
}

/// What a reply asks for.
enum Reply {
    /// The exchange is over, with a result.
    Done(Value),
    /// The exchange asks for requests, and continues in a function.
    Fetch {
        requests: Vec<Request>,
        state: Value,
        next: String,
    },
}

/// Runs the exchange from `start`.
fn run(
    executor: &Executor,
    program: &Program,
    start: Start,
    options: &CallOptions<'_>,
) -> Result<Value, DriveError> {
    let budget = executor.limits();
    let started = Instant::now();
    let mut next = Some(start);
    let mut rounds = 0;
    let mut requests = 0;
    let mut request_bytes = 0;
    let mut kept = 0;
    loop {
        if cancelled(options) {
            return Err(DriveError::Cancelled);
        }
        if started.elapsed() > budget.time {
            return Err(DriveError::Budget(format!(
                "the exchange ran longer than {:?}",
                budget.time
            )));
        }
        let start = next.take().expect("an exchange has a call to make");
        let value = match call(
            program,
            &start.address,
            start.args,
            start.continuation,
            options,
        ) {
            Ok(value) => value,
            Err(Call::Lookup(error)) if start.continuation => {
                return Err(DriveError::continuation(&start.address, error));
            }
            Err(Call::Lookup(error)) => return Err(DriveError::Entry(Box::new(error))),
            Err(Call::Failed(diagnostics)) => return Err(DriveError::Call(diagnostics)),
        };
        if started.elapsed() > budget.time {
            return Err(DriveError::Budget(format!(
                "the exchange ran longer than {:?}",
                budget.time
            )));
        }
        match reply(value)? {
            Reply::Done(result) => return Ok(result),
            Reply::Fetch {
                requests: round,
                state,
                next: continuation,
            } => {
                rounds += 1;
                if rounds > budget.rounds {
                    return Err(DriveError::Budget(format!(
                        "the exchange ran more than {} rounds",
                        budget.rounds
                    )));
                }
                if round.len() as u64 > budget.requests_per_round {
                    return Err(DriveError::Budget(format!(
                        "a round has more than {} requests",
                        budget.requests_per_round
                    )));
                }
                requests += round.len() as u64;
                if requests > budget.requests {
                    return Err(DriveError::Budget(format!(
                        "the exchange sent more than {} requests",
                        budget.requests
                    )));
                }
                request_bytes += round
                    .iter()
                    .map(|request| request.body.len() as u64)
                    .sum::<u64>();
                if request_bytes > budget.request_bytes {
                    return Err(DriveError::Budget(format!(
                        "the exchange sent more than {} bytes of requests",
                        budget.request_bytes
                    )));
                }
                unique_ids(&round)?;
                let responses = execute(executor, &round, started, options, &mut kept)?;
                let responses = responses_value(&responses)?;
                next = Some(Start::continuation(
                    &continuation,
                    vec![Arg::Value(state), Arg::Value(responses)],
                ));
            }
        }
    }
}

/// Returns whether the call was cancelled.
fn cancelled(options: &CallOptions<'_>) -> bool {
    options.cancel.is_some_and(|token| token.is_cancelled())
}

/// Why a call of the program could not be made.
enum Call {
    /// The function is not there, or does not fit the expected signature.
    Lookup(LookupError),
    /// The call failed.
    Failed(Diagnostics),
}

/// Calls `address` with `args`.
///
/// A continuation receives the state and the responses, so its second
/// parameter is `List<Response>`; a function that no longer has that shape
/// is `E0825`. An entry takes whatever the host passes.
fn call(
    program: &Program,
    address: &str,
    args: Vec<Arg>,
    continuation: bool,
    options: &CallOptions<'_>,
) -> Result<Value, Call> {
    let signature = if continuation {
        Signature::new()
            .param(Param::Dynamic)
            .param(Param::of::<Vec<Response>>())
    } else {
        let mut signature = Signature::new();
        for _ in 0..args.len() {
            signature = signature.param(Param::Dynamic);
        }
        signature
    };
    let function = program
        .function_dyn(address, &signature)
        .map_err(Call::Lookup)?;
    function.call(options, args).map_err(Call::Failed)
}

/// Returns the reply that `value` is, or why it is not one.
fn reply(value: Value) -> Result<Reply, DriveError> {
    let Value::Variant { ty, name, fields } = value else {
        return Err(DriveError::Reply(
            "the function returned a value that is not a `Reply`".to_owned(),
        ));
    };
    if ty != "Reply" && !ty.starts_with("Reply<") {
        return Err(DriveError::Reply(format!(
            "the function returned a `{ty}`, not a `Reply`"
        )));
    }
    let fields = fields.unwrap_or_default();
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    match name.as_str() {
        "done" => match field("result") {
            Some(result) => Ok(Reply::Done(result.clone())),
            None => Err(DriveError::Reply("`done` has no `result`".to_owned())),
        },
        "fetch" => {
            let requests = match field("requests") {
                Some(Value::List(items)) => {
                    items.iter().map(request).collect::<Result<Vec<_>, _>>()?
                }
                _ => {
                    return Err(DriveError::Reply(
                        "`fetch` has no `requests` list".to_owned(),
                    ));
                }
            };
            let state = field("state")
                .cloned()
                .ok_or_else(|| DriveError::Reply("`fetch` has no `state`".to_owned()))?;
            let next = match field("next") {
                Some(Value::Str(next)) => next.clone(),
                _ => {
                    return Err(DriveError::Reply(
                        "`fetch` has no `next` function name".to_owned(),
                    ));
                }
            };
            Ok(Reply::Fetch {
                requests,
                state,
                next,
            })
        }
        other => Err(DriveError::Reply(format!(
            "`{other}` is not a variant of `Reply`"
        ))),
    }
}

/// Returns the request that `value` describes.
fn request(value: &Value) -> Result<Request, DriveError> {
    Request::from_stav(HostValue::Data(value.clone()))
        .map_err(|error| DriveError::Reply(format!("a request does not fit: {error}")))
}

/// Returns the responses as the list a continuation takes.
fn responses_value(responses: &[Response]) -> Result<Value, DriveError> {
    let items = responses
        .iter()
        .map(|response| {
            let value = response
                .clone()
                .to_stav()
                .map_err(|error| DriveError::Reply(format!("a response does not fit: {error}")))?;
            match value {
                HostValue::Data(value) => Ok(value),
                _ => Err(DriveError::Reply("a response is not data".to_owned())),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::List(items))
}

/// Returns the error of a repeated request id.
fn unique_ids(requests: &[Request]) -> Result<(), DriveError> {
    let mut seen = BTreeSet::new();
    for request in requests {
        if !seen.insert(request.id.as_str()) {
            return Err(DriveError::Reply(format!(
                "`{}` names two requests of one round",
                request.id
            )));
        }
    }
    Ok(())
}

/// Sends the requests of one round and returns their responses in request
/// order, keeping the response bytes within the budget.
fn execute(
    executor: &Executor,
    requests: &[Request],
    started: Instant,
    options: &CallOptions<'_>,
    kept: &mut u64,
) -> Result<Vec<Response>, DriveError> {
    let budget = executor.limits();
    let mut responses: Vec<Option<Response>> = vec![None; requests.len()];
    let mut planned = Vec::new();
    for (index, request) in requests.iter().enumerate() {
        if executor.confirmed(request) {
            planned.push(index);
        } else {
            responses[index] = Some(Response::failed(
                &request.id,
                "the host did not confirm the request",
            ));
        }
    }
    let remaining = budget.response_bytes.saturating_sub(*kept);
    // A round splits what is left of the budget among its requests, so the
    // bodies of a round can never add up to more than the budget, whatever
    // order they arrive in.
    let share = remaining / u64::try_from(planned.len().max(1)).unwrap_or(1);
    let concurrent = usize::try_from(budget.concurrent.clamp(1, 64)).unwrap_or(1);
    for chunk in planned.chunks(concurrent) {
        if cancelled(options) {
            return Err(DriveError::Cancelled);
        }
        if started.elapsed() > budget.time {
            return Err(DriveError::Budget(format!(
                "the exchange ran longer than {:?}",
                budget.time
            )));
        }
        let sent: Vec<(usize, Response)> = thread::scope(|scope| {
            let mut handles = Vec::new();
            for &index in chunk {
                let request = &requests[index];
                let client = executor.client();
                handles.push((
                    index,
                    scope.spawn(move || client.send_with_limit(request, share)),
                ));
            }
            handles
                .into_iter()
                .map(|(index, handle)| {
                    let response = match handle.join() {
                        Ok(response) => response,
                        Err(_) => Response::unknown(
                            &requests[index].id,
                            "the client stopped unexpectedly",
                        ),
                    };
                    (index, response)
                })
                .collect()
        });
        for (index, response) in sent {
            if response
                .error()
                .is_some_and(|error| error.starts_with(TOO_LARGE))
            {
                return Err(DriveError::Budget(format!(
                    "the responses of a round are larger than the {} bytes left of the budget",
                    share
                )));
            }
            responses[index] = Some(response);
        }
    }
    *kept += responses
        .iter()
        .flatten()
        .map(response_body_len)
        .sum::<u64>();
    Ok(responses
        .into_iter()
        .map(|response| response.expect("every request has a response"))
        .collect())
}

/// Returns the bytes of the body a response kept.
fn response_body_len(response: &Response) -> u64 {
    match response {
        Response::Ok { body, .. } => body.len() as u64,
        Response::Failed { .. } | Response::Unknown { .. } => 0,
    }
}

/// Why an exchange stopped.
#[derive(Debug)]
pub enum DriveError {
    /// The entry function is not a function of the program.
    Entry(Box<LookupError>),
    /// A call of the program failed.
    Call(Diagnostics),
    /// A continuation no longer names a function of the expected type
    /// (`E0825`).
    Continuation(Box<Diagnostic>),
    /// A reply is not a `Reply`, or one of its parts does not fit.
    Reply(String),
    /// A budget limit stopped the exchange.
    Budget(String),
    /// The host cancelled the exchange.
    Cancelled,
}

impl DriveError {
    /// Returns the diagnostic of a continuation that no longer fits, which
    /// is `E0825`.
    fn continuation(address: &str, error: LookupError) -> Self {
        Self::Continuation(Box::new(
            Diagnostic::error(
                "E0825",
                Span { start: 0, end: 0 },
                format!("the continuation `{address}` no longer fits: {error}"),
            )
            .with_help(
                "resume the exchange from a state and a continuation of the current program",
            ),
        ))
    }
}

impl std::fmt::Display for DriveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entry(error) => write!(f, "the entry function is not there: {error}"),
            Self::Call(diagnostics) => write!(f, "{diagnostics}"),
            Self::Continuation(diagnostic) => {
                write!(f, "{}: {}", diagnostic.code, diagnostic.message)
            }
            Self::Reply(message) => write!(f, "{message}"),
            Self::Budget(limit) => write!(f, "{limit}"),
            Self::Cancelled => f.write_str("the exchange was cancelled"),
        }
    }
}

impl std::error::Error for DriveError {}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
