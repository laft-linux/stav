//! Driving a `fetch` exchange from a fixture.
//!
//! A program that talks to the network returns a `Reply` that names the
//! requests it wants and the function that continues after them, as
//! `caps/http` declares. `stav call --fixture` needs no host to run such a
//! program: each round of the exchange takes its responses from a file
//! instead of from a server. The loop follows the one in `stav_caps::drive`,
//! with a fixture in place of the client.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::Path;

use stav::{Arg, CallOptions, Param, Program, Signature, Value};

use crate::report::Emitter;
use crate::run::{report_lookup, value_of};

/// The largest number of characters of a value that an error message quotes.
const QUOTED: usize = 60;

/// The canned responses of an exchange, one round at a time.
pub(crate) struct Fixture {
    /// The rounds that no reply has asked for yet.
    rounds: VecDeque<Vec<Value>>,
    /// The number of rounds the file holds.
    total: usize,
    /// The number of rounds the exchange has taken.
    taken: usize,
}

impl Fixture {
    /// Reads the fixture at `path`, or returns none when `path` is none.
    pub(crate) fn read(path: Option<&Path>) -> io::Result<Option<Self>> {
        let Some(path) = path else {
            return Ok(None);
        };
        let text = fs::read_to_string(path).map_err(|e| crate::read_error(path, &e))?;
        let name = format!("`{}`", path.display());
        Ok(Some(Self::parse(&name, &text)?))
    }

    /// Reads the fixture `name` from `text`: an array of rounds, each an
    /// array of responses.
    fn parse(name: &str, text: &str) -> io::Result<Self> {
        let json: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| invalid(name, &format!("it is not JSON: {e}")))?;
        let serde_json::Value::Array(rounds) = json else {
            return Err(invalid(name, "it is not a JSON array"));
        };
        let mut out = VecDeque::with_capacity(rounds.len());
        for (index, round) in rounds.iter().enumerate() {
            let serde_json::Value::Array(responses) = round else {
                return Err(invalid(
                    name,
                    &format!("round {} is not a JSON array", index + 1),
                ));
            };
            let mut items = Vec::with_capacity(responses.len());
            for (at, response) in responses.iter().enumerate() {
                items.push(response_of(response).map_err(|reason| {
                    invalid(
                        name,
                        &format!(
                            "response {} of round {} cannot be read: {reason}",
                            at + 1,
                            index + 1
                        ),
                    )
                })?);
            }
            out.push_back(items);
        }
        let total = out.len();
        Ok(Self {
            rounds: out,
            total,
            taken: 0,
        })
    }

    /// Takes the next round, if the file holds one.
    fn take(&mut self) -> Option<Vec<Value>> {
        let round = self.rounds.pop_front()?;
        self.taken += 1;
        Some(round)
    }

    /// Returns the number of rounds no reply has taken.
    fn left(&self) -> usize {
        self.rounds.len()
    }
}

/// Returns `count` rounds, for a message.
fn rounds(count: usize) -> String {
    if count == 1 {
        "1 round".to_owned()
    } else {
        format!("{count} rounds")
    }
}

/// Returns an error that says the fixture `name` cannot be read and why.
fn invalid(name: &str, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("cannot read the fixture from {name}: {reason}"),
    )
}

/// Returns the value of one canned response, which is the canonical JSON of
/// a variant: an object with one entry, the variant name and its fields, or
/// `null` for the fields of a variant without payload.
fn response_of(json: &serde_json::Value) -> Result<Value, String> {
    let mut path = Vec::new();
    let value = value_of(json, &mut path)?;
    let Value::Map(entries) = value else {
        return Err(
            "it is not an object with one entry, the variant name and its fields".to_owned(),
        );
    };
    let mut entries = entries.into_iter();
    let Some((name, payload)) = entries.next() else {
        return Err("it is an empty object, not a variant".to_owned());
    };
    if entries.next().is_some() {
        return Err("it holds more than one variant".to_owned());
    }
    let fields = match payload {
        Value::Map(fields) => Some(fields),
        Value::None => None,
        _ => return Err(format!("the fields of `{name}` are not an object")),
    };
    Ok(Value::Variant {
        ty: String::new(),
        name,
        fields,
    })
}

/// What an exchange ended with.
pub(crate) enum Step {
    /// The exchange is over, with the value to print.
    Done(Value),
    /// The program or the fixture failed, which has been reported.
    Failed,
}

/// Calls the function `address` with `arguments` and, when `fixture` is
/// present, follows the exchange it starts until a `done` reply.
///
/// Returns the result of `done`, or the value the function returned when
/// there is no fixture. A failure to look a function up, a failed call and a
/// value that is not a `Reply` are reported here and give [`Step::Failed`].
///
/// # Errors
///
/// Returns an error when the fixture itself cannot be read or does not
/// describe the exchange the program makes.
pub(crate) fn run(
    program: &Program,
    address: &str,
    arguments: Vec<Arg>,
    options: &CallOptions<'_>,
    fixture: Option<&mut Fixture>,
    emitter: &Emitter,
) -> io::Result<Step> {
    let Some(fixture) = fixture else {
        return Ok(match call(program, address, arguments, options, emitter)? {
            Some(value) => Step::Done(value),
            None => Step::Failed,
        });
    };
    let mut next = (address.to_owned(), arguments);
    loop {
        let Some(value) = call(program, &next.0, next.1, options, emitter)? else {
            return Ok(Step::Failed);
        };
        match reply(value) {
            Ok(Reply::Done(result)) => {
                if fixture.left() > 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "the fixture has {} left, and the program is done",
                            rounds(fixture.left())
                        ),
                    ));
                }
                return Ok(Step::Done(result));
            }
            Ok(Reply::Fetch {
                ids,
                state,
                next: continuation,
            }) => {
                let Some(responses) = fixture.take() else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "the fixture has {}, and the program asked for round {}",
                            rounds(fixture.total),
                            fixture.taken + 1
                        ),
                    ));
                };
                check(&responses, &ids, fixture.taken)?;
                next = (
                    continuation,
                    vec![Arg::Value(state), Arg::Value(Value::List(responses))],
                );
            }
            Err(reason) => {
                report(&reason)?;
                return Ok(Step::Failed);
            }
        }
    }
}

/// Writes `error: reason` to standard error.
fn report(reason: &str) -> io::Result<()> {
    use std::io::Write;
    writeln!(io::stderr().lock(), "error: {reason}")
}

/// Checks that the responses of a round answer its requests, in order.
fn check(responses: &[Value], ids: &[String], round: usize) -> io::Result<()> {
    if responses.len() != ids.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "round {round} of the fixture has {} {}, and the program asked for {} {}",
                responses.len(),
                if responses.len() == 1 {
                    "response"
                } else {
                    "responses"
                },
                ids.len(),
                if ids.len() == 1 {
                    "request"
                } else {
                    "requests"
                }
            ),
        ));
    }
    for (response, id) in responses.iter().zip(ids) {
        let Value::Variant { fields, .. } = response else {
            continue;
        };
        let given = fields
            .as_ref()
            .and_then(|fields| fields.iter().find(|(key, _)| key == "id"))
            .map(|(_, value)| value);
        match given {
            Some(Value::Str(text)) if text == id => {}
            Some(Value::Str(text)) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "response `{text}` of round {round}, and request `{id}` of the program"
                    ),
                ));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "a response of round {round} has no string `id`, and the program asked for `{id}`"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// What a function returned in an exchange.
enum Reply {
    /// The exchange is over, with a result.
    Done(Value),
    /// The program asks for requests, and continues in a function.
    Fetch {
        ids: Vec<String>,
        state: Value,
        next: String,
    },
}

/// Reads the reply that `value` is, or gives the reason it is not one.
fn reply(value: Value) -> Result<Reply, String> {
    let Value::Variant { ty, name, fields } = &value else {
        return Err(not_a_reply(&value));
    };
    if ty != "Reply" && !ty.starts_with("Reply<") {
        return Err(not_a_reply(&value));
    }
    let empty = Vec::new();
    let fields = fields.as_ref().unwrap_or(&empty);
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    match name.as_str() {
        "done" => match field("result") {
            Some(result) => Ok(Reply::Done(result.clone())),
            None => Err("`done` of the reply has no `result`".to_owned()),
        },
        "fetch" => {
            let mut ids: Vec<String> = Vec::new();
            if let Some(Value::List(items)) = field("requests") {
                for item in items {
                    let entries = match item {
                        Value::Map(entries)
                        | Value::Struct {
                            fields: entries, ..
                        } => entries,
                        _ => return Err("a request of `fetch` is not a struct".to_owned()),
                    };
                    let id = entries
                        .iter()
                        .find(|(key, _)| key == "id")
                        .and_then(|(_, value)| match value {
                            Value::Str(id) => Some(id.clone()),
                            _ => None,
                        })
                        .ok_or_else(|| "a request of `fetch` has no string `id`".to_owned())?;
                    if ids.contains(&id) {
                        return Err(format!("`{id}` names two requests of one round"));
                    }
                    ids.push(id);
                }
            } else {
                return Err("`fetch` of the reply has no `requests` list".to_owned());
            }
            let state = field("state")
                .cloned()
                .ok_or_else(|| "`fetch` of the reply has no `state`".to_owned())?;
            let next = match field("next") {
                Some(Value::Str(next)) => next.clone(),
                _ => return Err("`fetch` of the reply has no `next` function name".to_owned()),
            };
            Ok(Reply::Fetch { ids, state, next })
        }
        other => Err(format!("`{other}` is not a variant of `Reply`")),
    }
}

/// Returns the reason a value is not a `Reply`.
fn not_a_reply(value: &Value) -> String {
    let text = match value {
        Value::Variant { name, .. } => name.clone(),
        value => {
            let mut text = match value.to_canonical_json() {
                Ok(text) => text,
                Err(error) => {
                    return format!(
                        "the function did not return a `Reply` to drive with a fixture, and its result cannot be displayed: {error}"
                    );
                }
            };
            if text.chars().count() > QUOTED {
                text = text.chars().take(QUOTED - 3).collect();
                text.push_str("...");
            }
            text
        }
    };
    format!("the function returned `{text}`, which is not a `Reply` to drive with a fixture")
}

/// Calls `address` with `arguments`, reporting a lookup failure or a failed
/// call. A continuation takes the state and the responses, so it has two
/// parameters; the command does not know their declared types, so it looks
/// the function up dynamically and lets the call check that the values fit.
fn call(
    program: &Program,
    address: &str,
    arguments: Vec<Arg>,
    options: &CallOptions<'_>,
    emitter: &Emitter,
) -> io::Result<Option<Value>> {
    let mut signature = Signature::new();
    for _ in &arguments {
        signature = signature.param(Param::Dynamic);
    }
    let function = match program.function_dyn(address, &signature) {
        Ok(function) => function,
        Err(error) => {
            report_lookup(&error, arguments.len())?;
            return Ok(None);
        }
    };
    match function.call(options, arguments) {
        Ok(value) => Ok(Some(value)),
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            Ok(None)
        }
    }
}
