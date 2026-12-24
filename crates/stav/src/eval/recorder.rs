//! Records everything that a host can observe of evaluating one program.
//!
//! Two evaluators agree on a program when their records of it are equal. A
//! record has one phase for each way to run the program: the whole root,
//! selected attributes, a validation, the preparation of its bindings and
//! each call. A phase holds the result with its spans and record, the steps
//! and bytes that were charged, and where the evaluation stops under a
//! series of lower limits.
//!
//! Only the counters of [`crate::work`] are not part of the public API, so
//! that a program outside the crate can compile this file against another
//! revision.
//!
//! A program is written as the fixtures of `tests/eval.rs` are, with these
//! further options:
//!
//! - `#! library`: the entry files have no root struct,
//! - `#! script`: the root allows recursion,
//! - `#! host`: the program can import `host/app`, whose functions are those
//!   of [`host_functions`],
//! - `#! opaque <Struct>.<field>...`: fields that stay unchecked,
//! - `#! select <path>...`: attributes to select together. Without this
//!   option, the first fields of the root are selected,
//! - `#! call <function> <arguments>`: a call with a JSON array of arguments.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::{
    Arg, AttrPath, CallCx, CallError, CallOptions, CancelToken, Checked, Diagnostics, Digest,
    Evaluated, FieldName, FileId, Host, HostBuilder, HostError, HostFn, HostModule, HostValues,
    ImplicitRefs, ImportRoot, Limits, MemoryLoader, Param, Profile, Program, Record, RootSpec,
    Signature, Source, Span, SymbolType, Value, analyze, check,
};

const ROOT_DIR: &str = "app";

/// The bindings of the module `host/app`, whose annotated one the recorder
/// supplies.
const HOST_SOURCE: &str = "let base: Int = 3\nlet plain = 7\n";

/// How many runs a record takes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Detail {
    /// The most limits to try for each kind of limit. While the charges are
    /// fewer than half of it, the limit strikes at each of them once.
    pub(crate) strikes: usize,
    /// The most fields to select one by one.
    pub(crate) fields: usize,
}

/// What one way to run a program gives.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Phase {
    pub(crate) name: String,
    /// `ok` or the codes of the errors, with the steps and bytes charged.
    pub(crate) outcome: String,
    /// What each part of the record is about, and its lines.
    pub(crate) parts: Vec<(&'static str, String)>,
}

/// A program with the ways to run it.
struct Subject {
    host: Host,
    loader: MemoryLoader,
    root: RootSpec,
    limits: Limits,
    hosted: bool,
    selections: Vec<Vec<AttrPath>>,
    calls: Vec<(String, String)>,
}

/// The result of one run.
struct Run {
    result: Result<String, Diagnostics>,
    /// What the run read beside its inputs.
    read: String,
    spent: (u64, u64),
}

/// How much of the result a run writes down.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
    Everything,
    /// Only whether it succeeded, because a run under a lower limit that
    /// succeeds repeats the first one.
    Success,
}

thread_local! {
    /// The token of the current call, for the host functions that trip it.
    static TOKEN: RefCell<CancelToken> = RefCell::new(CancelToken::new());
}

/// Records every way to run the program `text`.
///
/// # Errors
///
/// Returns the diagnostics of a program that does not check.
///
/// # Panics
///
/// Panics when an option of `text` is malformed.
pub(crate) fn record(text: &str, detail: Detail) -> Result<Vec<Phase>, Diagnostics> {
    let subject = subject(text);
    let mut phases = Vec::new();
    let checked = check(&subject.host, &subject.root)?;
    let values = match subject.hosted {
        true => HostValues::new().with("host/app", "base", Value::Int(4)),
        false => HostValues::new(),
    };
    if subject.root.root_struct.is_some() {
        evaluations(&mut phases, &checked, &subject, &values, detail);
    }
    phases.push(phase("validate", subject.limits, detail, |limits, _| {
        run(|| Ok((checked.validate(limits).map(|()| String::new()), None)))
    }));
    if subject.hosted {
        interface(&mut phases, &subject, detail);
    }
    let few = Detail {
        strikes: detail.strikes.min(16),
        ..detail
    };
    phases.push(phase("prepare", subject.limits, few, |limits, _| {
        let Ok(checked) = check(&subject.host, &subject.root) else {
            return run(|| Err(()));
        };
        run(|| {
            Ok(match checked.prepare(limits) {
                Ok(program) => (Ok(String::new()), Some(program.record().clone())),
                Err(errors) => (Err(errors), None),
            })
        })
    }));
    if !subject.calls.is_empty()
        && let Ok(program) = checked.prepare(&subject.limits)
    {
        for (name, arguments) in &subject.calls {
            call(&mut phases, &program, name, arguments, &subject, detail);
        }
    }
    Ok(phases)
}

/// Records the evaluations of the whole root and of selected attributes.
fn evaluations(
    phases: &mut Vec<Phase>,
    checked: &Checked,
    subject: &Subject,
    values: &HostValues,
    detail: Detail,
) {
    let evaluate = |paths: &[AttrPath], limits: &Limits, show: Show| {
        run(|| {
            Ok(match checked.eval_selected(limits, values, paths) {
                Ok(evaluated) => (
                    Ok(match show {
                        Show::Everything => evaluated_text(&evaluated),
                        Show::Success => String::new(),
                    }),
                    Some(evaluated.record().clone()),
                ),
                Err(errors) => (Err(errors), None),
            })
        })
    };
    let whole = [AttrPath::root()];
    phases.push(phase("eval", subject.limits, detail, |limits, show| {
        evaluate(&whole, limits, show)
    }));
    let mut selections = subject.selections.clone();
    if selections.is_empty() {
        let schema = checked.schema();
        let root = schema
            .structs
            .iter()
            .find(|s| Some(&s.name) == subject.root.root_struct.as_ref());
        let fields: Vec<AttrPath> = root
            .iter()
            .flat_map(|root| &root.fields)
            .take(detail.fields)
            .map(|field| AttrPath::new([field.name.clone()]))
            .collect();
        selections.extend(fields.iter().map(|path| vec![path.clone()]));
        if fields.len() > 1 {
            selections.push(fields.into_iter().rev().collect());
        }
    }
    let few = Detail {
        strikes: detail.strikes / 4,
        ..detail
    };
    for paths in selections {
        let names: Vec<String> = paths.iter().map(ToString::to_string).collect();
        let name = format!("select {}", names.join(" "));
        phases.push(phase(name, subject.limits, few, |limits, show| {
            evaluate(&paths, limits, show)
        }));
    }
}

/// Records the validation of the program against the interface of its host,
/// where every symbol and host value is unknown.
fn interface(phases: &mut Vec<Phase>, subject: &Subject, detail: Detail) {
    let Ok(text) = subject.host.interface(&subject.root) else {
        return;
    };
    let Ok((host, mut root)) = Host::from_interface("app.stav", &text, subject.loader.clone())
    else {
        return;
    };
    root.entries = subject.root.entries.clone();
    root.import_roots = subject.root.import_roots.clone();
    let checked = analyze(&host, &root);
    phases.push(phase(
        "validate interface",
        subject.limits,
        detail,
        |limits, _| run(|| Ok((checked.validate(limits).map(|()| String::new()), None))),
    ));
}

/// Records the calls of one function: with values, and with the Rust types
/// that fit a function of integers.
fn call(
    phases: &mut Vec<Phase>,
    program: &Program,
    name: &str,
    arguments: &str,
    subject: &Subject,
    detail: Detail,
) {
    let json: Vec<serde_json::Value> =
        serde_json::from_str(arguments).expect("the arguments of a call are a JSON array");
    let values: Vec<Value> = json.iter().map(value).collect();
    let signature = values
        .iter()
        .fold(Signature::new(), |s, _| s.param(Param::Dynamic));
    let label = format!("{name} {arguments}");
    let function = match program.function_dyn(name, &signature) {
        Ok(function) => function,
        Err(error) => {
            phases.push(Phase {
                name: format!("call {label}"),
                outcome: "no function".to_owned(),
                parts: vec![("result", format!("{error}\n"))],
            });
            return;
        }
    };
    let dynamic = |opts: &CallOptions<'_>| {
        let arguments = values.iter().cloned().map(Arg::Value).collect();
        called(opts, |opts| {
            let result = function.call_recorded(opts, arguments);
            result.map(|(value, record)| (format!("{value:?}\n"), record))
        })
    };
    let mut found = phase(
        format!("call {label}"),
        subject.limits,
        detail,
        |limits, _| {
            let opts = options(*limits);
            dynamic(&opts)
        },
    );
    let stops = stopped(subject.limits, dynamic);
    found.parts.push(("cancel", stops));
    phases.push(found);

    let integers: Option<Vec<i64>> = json.iter().map(serde_json::Value::as_i64).collect();
    let few = Detail {
        strikes: detail.strikes.min(12),
        ..detail
    };
    macro_rules! typed {
        ($args:ty, $values:expr, $($result:ty),*) => {{$(
            if let Ok(function) = program.function::<$args, $result>(name) {
                let name = format!("typed call {label}");
                phases.push(phase(name, subject.limits, few, |limits, _| {
                    let opts = options(*limits);
                    called(&opts, |opts| {
                        let result = function.call_recorded(opts, $values);
                        result.map(|(value, record)| (format!("{value:?}\n"), record))
                    })
                }));
            }
        )*}};
    }
    match integers.as_deref() {
        Some(&[a]) => typed!((i64,), (a,), i64, bool, String, Vec<i64>, Option<i64>),
        Some(&[a, b]) => typed!((i64, i64), (a, b), i64, bool, String, Vec<i64>, Option<i64>),
        _ => {}
    }
}

#[allow(
    clippy::field_reassign_with_default,
    reason = "a program outside the crate cannot write the fields of this type"
)]
fn options<'a>(limits: Limits) -> CallOptions<'a> {
    let mut opts = CallOptions::default();
    opts.limits = limits;
    opts
}

/// Runs a call with a fresh token.
fn called(
    opts: &CallOptions<'_>,
    call: impl FnOnce(&CallOptions<'_>) -> Result<(String, Record), CallError>,
) -> Run {
    let fresh = CancelToken::new();
    let token = opts.cancel.unwrap_or(&fresh);
    TOKEN.set(token.clone());
    let mut opts = *opts;
    opts.cancel = Some(token);
    run(|| {
        Ok(match call(&opts) {
            Ok((text, record)) => (Ok(text), Some(record)),
            Err(error) => (Err(error.diagnostics), Some(error.record)),
        })
    })
}

/// Returns the lines of how a call stops for a token that is tripped before
/// it starts and for a deadline that has passed, also when it has no steps
/// left.
fn stopped(limits: Limits, call: impl Fn(&CallOptions<'_>) -> Run) -> String {
    let mut out = String::new();
    let token = CancelToken::new();
    token.cancel();
    for steps in [limits.steps, 0, 1] {
        let mut opts = options(Limits { steps, ..limits });
        opts.cancel = Some(&token);
        line(&mut out, &format!("cancelled, steps {steps}"), &call(&opts));
        opts.cancel = None;
        opts.deadline = Some(Instant::now());
        line(&mut out, &format!("too late, steps {steps}"), &call(&opts));
    }
    out
}

/// Runs a program once and reads the counters. The result is `None` when
/// there was nothing to run.
fn run(work: impl FnOnce() -> Result<(Result<String, Diagnostics>, Option<Record>), ()>) -> Run {
    crate::work::take_spent();
    let (result, record) = work().expect("the program checks as it did before");
    let mut read = String::new();
    for call in record.iter().flat_map(Record::calls) {
        let at = place(call.at.file, call.at.span);
        write!(read, " called {} at {at}", call.function).expect("a string takes any text");
    }
    for input in record.iter().flat_map(Record::inputs) {
        write!(read, " read {} {:?}", input.name, input.digest).expect("a string takes any text");
    }
    Run {
        result,
        read,
        spent: crate::work::take_spent(),
    }
}

/// Runs a program under `limits` and then under lower ones.
fn phase(
    name: impl Into<String>,
    limits: Limits,
    detail: Detail,
    run: impl Fn(&Limits, Show) -> Run,
) -> Phase {
    let first = run(&limits, Show::Everything);
    let (steps, bytes) = first.spent;
    let mut result = match &first.result {
        Ok(value) => value.clone(),
        Err(errors) => errors.to_string(),
    };
    line(&mut result, "result", &first);
    let codes = match &first.result {
        Ok(_) => "ok".to_owned(),
        Err(errors) => {
            let codes: Vec<&str> = errors.iter().map(|e| e.diagnostic.code).collect();
            codes.join("+")
        }
    };
    let outcome = format!("{codes} {steps} steps {bytes} bytes");
    let first = brief(&first);
    let lower = |limits: Limits| run(&limits, Show::Success);

    let most = detail.strikes;
    let (stopped_steps, _) = charges("steps", most, steps, &first, |steps| {
        let run = lower(Limits { steps, ..limits });
        (run.spent.0, run)
    });
    let (stopped_bytes, stops) = charges("bytes", most, bytes, &first, |value_bytes| {
        let run = lower(Limits {
            value_bytes,
            ..limits
        });
        (run.spent.1, run)
    });
    // Where the bytes run out, a limit of the steps so far stops the program
    // there or just before, which shows the order of the two charges.
    let mut both = String::new();
    let every = stops.len().div_ceil((most / 4).max(1)).max(1);
    for (value_bytes, spent) in stops.into_iter().step_by(every) {
        for steps in [spent.saturating_sub(1), spent] {
            let run = lower(Limits {
                steps,
                value_bytes,
                ..limits
            });
            line(
                &mut both,
                &format!("steps {steps} bytes {value_bytes}"),
                &run,
            );
        }
    }
    let few = most.min(16);
    let string = threshold("string", few, limits.string_bytes, &first, |n| {
        lower(Limits {
            string_bytes: n,
            ..limits
        })
    });
    let length = threshold("length", few, limits.collection_len, &first, |n| {
        lower(Limits {
            collection_len: n,
            ..limits
        })
    });
    let depth = threshold("depth", few, limits.depth.into(), &first, |n| {
        lower(Limits {
            depth: u32::try_from(n).unwrap_or(u32::MAX),
            ..limits
        })
    });
    Phase {
        name: name.into(),
        outcome,
        parts: vec![
            ("result", result.replace('\\', "/")),
            ("steps", stopped_steps),
            ("bytes", stopped_bytes),
            ("both", both),
            ("string", string),
            ("length", length),
            ("depth", depth),
        ],
    }
}

/// Returns the lines of where a program stops under limits below `end`, the
/// count that it needs, and each limit with the steps at that point.
///
/// A run that stops was charged for the work that did not fit. So the next
/// higher count to try is the one it reached, and the limit strikes at every
/// charge once. When half of `most` runs were not enough, the rest of the
/// counts is split evenly.
fn charges(
    what: &str,
    most: usize,
    end: u64,
    first: &str,
    run: impl Fn(u64) -> (u64, Run),
) -> (String, Vec<(u64, u64)>) {
    let (mut out, mut found) = (String::new(), Vec::new());
    let mut try_limit = |limit: u64| {
        let (reached, run) = run(limit);
        line(&mut out, &format!("{what} {limit}"), &run);
        let same = brief(&run) == first;
        if !same {
            found.push((limit, run.spent.0));
        }
        (reached, same)
    };
    if !try_limit(end).1 {
        try_limit(end.saturating_add(1));
    }
    let mut limit = 0;
    for left in (0..most).rev() {
        if limit >= end {
            break;
        }
        let (reached, same) = try_limit(limit);
        if same {
            break;
        }
        let mut next = reached.max(limit + 1);
        if left <= most / 2 {
            next = next.max(limit + (end - limit) / (left as u64 + 1));
        }
        limit = match limit < end - 1 {
            true => next.min(end - 1),
            false => end,
        };
    }
    (out, found)
}

/// Returns the lines of where a program stops under limits up to the lowest
/// one that changes nothing.
fn threshold(what: &str, most: usize, end: u64, first: &str, run: impl Fn(u64) -> Run) -> String {
    let mut out = String::new();
    let mut try_limit = |limit: u64| {
        let run = run(limit);
        line(&mut out, &format!("{what} {limit}"), &run);
        brief(&run) == first
    };
    let (mut low, mut high) = (0, 0);
    while high < end && !try_limit(high) {
        low = high + 1;
        high = (high * 2).max(1);
    }
    high = high.min(end);
    while low < high {
        let middle = low.midpoint(high);
        match try_limit(middle) {
            true => high = middle,
            false => low = middle + 1,
        }
    }
    for i in 1..most as u64 / 2 {
        let limit = low * i / (most as u64 / 2);
        if limit > 0 && !limit.is_power_of_two() {
            try_limit(limit);
        }
    }
    out
}

fn line(out: &mut String, what: &str, run: &Run) {
    writeln!(out, "{what}: {}", brief(run)).expect("a string takes any text");
}

/// Returns what a run gave on one line: the codes and places of its errors,
/// what it read and what it was charged.
fn brief(run: &Run) -> String {
    let mut out = String::new();
    match &run.result {
        Ok(_) => out.push_str("ok"),
        Err(errors) => {
            for error in errors.iter() {
                let d = &error.diagnostic;
                let at = error
                    .file
                    .map_or_else(|| "-".to_owned(), |f| place(f, d.span));
                write!(out, "{} {at}", d.code).expect("a string takes any text");
                for label in &d.labels {
                    let at = label
                        .file
                        .map_or_else(|| "-".to_owned(), |f| place(f, label.span));
                    write!(out, " < {at}").expect("a string takes any text");
                }
                out.push(' ');
            }
        }
    }
    let (steps, bytes) = run.spent;
    write!(out, "{} | {steps} {bytes}", run.read).expect("a string takes any text");
    out
}

fn place(file: FileId, span: Span) -> String {
    format!("{}:{}-{}", file.index(), span.start, span.end)
}

/// Writes the value with one line for each attribute, which holds its
/// priority, its spans and its contributions, and then its symbols.
fn evaluated_text(evaluated: &Evaluated) -> String {
    let mut out = String::new();
    let mut stack = vec![(AttrPath::root(), evaluated.value())];
    let mut left = 4000;
    while let Some((path, value)) = stack.pop() {
        left -= 1;
        if left == 0 {
            break;
        }
        let shown = match value {
            Value::List(items) => format!("list of {}", items.len()),
            Value::Set(items) => format!("set of {}", items.len()),
            Value::Map(entries) => format!("map of {}", entries.len()),
            Value::Struct { name, .. } => format!("struct {name}"),
            Value::Variant { ty, name, fields } => {
                format!(
                    "{ty}.{name} with {:?} fields",
                    fields.as_ref().map(Vec::len)
                )
            }
            scalar => format!("{scalar:?}"),
        };
        attribute(&mut out, evaluated, &path, &shown);
        let first = stack.len();
        match value {
            Value::List(items) | Value::Set(items) => {
                let items = items.iter().enumerate();
                stack.extend(items.map(|(i, item)| (path.join(i.to_string()), item)));
            }
            Value::Map(entries)
            | Value::Struct {
                fields: entries, ..
            } => {
                stack.extend(
                    entries
                        .iter()
                        .map(|(key, item)| (path.join(key.clone()), item)),
                );
            }
            Value::Variant { name, fields, .. } => {
                let path = path.join(name.clone());
                let fields = fields.iter().flatten();
                stack.extend(fields.map(|(key, item)| (path.join(key.clone()), item)));
            }
            _ => {}
        }
        stack[first..].reverse();
        if stack.len() == first && !path.keys().is_empty() {
            attribute(
                &mut out,
                evaluated,
                &path.join("missing".to_owned()),
                "nothing",
            );
        }
    }
    for ty in ["Pkg", "License"] {
        for (text, path, at) in evaluated.symbol_paths(ty) {
            let at = place(at.file, at.span);
            writeln!(out, "symbol {ty} {text:?} {path} {at}").expect("a string takes any text");
        }
    }
    out
}

fn attribute(out: &mut String, evaluated: &Evaluated, path: &AttrPath, shown: &str) {
    write!(out, "{path} = {shown}").expect("a string takes any text");
    if let Some(priority) = evaluated.priority(path) {
        write!(out, " {}", priority.name()).expect("a string takes any text");
    }
    for at in evaluated.spans(path) {
        write!(out, " {}", place(at.file, at.span)).expect("a string takes any text");
    }
    for c in evaluated.contributions(path) {
        let won = if c.won { "won" } else { "lost" };
        let at = place(c.at.file, c.at.span);
        write!(out, " [{} {won} {at}", c.priority.name()).expect("a string takes any text");
        for at in c.through {
            write!(out, " through {}", place(at.file, at.span)).expect("a string takes any text");
        }
        out.push(']');
    }
    out.push('\n');
}

/// Returns the value that JSON writes.
fn value(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Null => Value::None,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(n) => Value::Int(n),
            None => Value::Float(n.as_f64().expect("a JSON number is a float")),
        },
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(items) => Value::List(items.iter().map(value).collect()),
        serde_json::Value::Object(entries) => Value::Map(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), value(item)))
                .collect(),
        ),
    }
}

/// Adds the functions of the module `host/app`: ones that give a result,
/// read something, fail, panic, declare a cost and trip the token of the
/// call.
fn host_functions(builder: &mut HostBuilder) {
    let trip = || TOKEN.with_borrow(CancelToken::cancel);
    builder
        .module("host/app")
        .source(HOST_SOURCE)
        .function("add", HostFn::new(|a: i64, b: i64| Ok(a.wrapping_add(b))))
        .function("flag", HostFn::new(|n: i64| Ok(n > 1)))
        .function("word", HostFn::new(|n: i64| Ok(format!("w{n}"))))
        .function(
            "words",
            HostFn::new(|n: i64| Ok(vec!["w".to_owned(); n.clamp(0, 9) as usize])),
        )
        .function("pick", HostFn::new(|n: i64| Ok(Some(n).filter(|n| *n > 1))))
        .function(
            "total",
            HostFn::new(|xs: Vec<i64>| Ok(xs.iter().fold(0, |a: i64, b| a.wrapping_add(*b)))),
        )
        .function("now", HostFn::new(|| Ok(5i64)).deterministic(false))
        .function(
            "read",
            HostFn::new(|cx: &CallCx<'_>, name: String| {
                cx.record_input(name, Digest::new([7; 32]));
                Ok(1i64)
            }),
        )
        .function(
            "refuse",
            HostFn::new(|n: i64| match n {
                0 => Ok(0),
                _ => Err(HostError::from("the host refuses")),
            }),
        )
        .function(
            "panics",
            HostFn::new(|n: i64| -> Result<i64, HostError> {
                match n {
                    0 => Ok(0),
                    _ => std::panic::resume_unwind(Box::new("the host panics")),
                }
            }),
        )
        .function(
            "priced",
            HostFn::new(|n: i64| Ok(n)).cost(|(n,): &(i64,)| n.unsigned_abs()),
        )
        .function(
            "weighed",
            HostFn::new(|xs: Vec<i64>| Ok(xs.len() as i64))
                .cost(|(xs,): &(Vec<i64>,)| xs.len() as u64),
        )
        .function(
            "trips",
            HostFn::new(move |n: i64| {
                trip();
                Ok(n)
            }),
        )
        .function(
            "trips_and_costs",
            HostFn::new(|n: i64| Ok(n)).cost(move |_: &(i64,)| {
                trip();
                u64::MAX
            }),
        );
}

fn lowercase(text: &str) -> Result<String, String> {
    if text.contains(' ') {
        return Err("a symbol has no spaces".to_owned());
    }
    Ok(text.to_lowercase())
}

fn user_groups(root: &Value) -> Vec<String> {
    match root.get("users") {
        Some(Value::Map(users)) => users.iter().map(|(name, _)| name.clone()).collect(),
        _ => Vec::new(),
    }
}

/// Reads a program with its options and files.
fn subject(text: &str) -> Subject {
    let mut options = Vec::new();
    let mut sections: Vec<(String, String, String)> = Vec::new();
    for line in text.split_inclusive('\n') {
        if let Some(header) = line.strip_prefix("#- ") {
            let (kind, name) = header
                .trim()
                .split_once(' ')
                .expect("a section has a kind and a name");
            sections.push((kind.to_owned(), name.to_owned(), String::new()));
        } else if let Some((_, _, body)) = sections.last_mut() {
            body.push_str(line);
        } else if let Some(option) = line
            .strip_prefix("#! ")
            .filter(|option| !option.starts_with("edition"))
        {
            options.push(option.trim());
        } else {
            sections.push(("file".to_owned(), "main.stav".to_owned(), line.to_owned()));
        }
    }
    let mut loader = MemoryLoader::new();
    let mut files = Vec::new();
    for (kind, name, body) in &sections {
        match kind.as_str() {
            "file" => {
                let path = format!("{ROOT_DIR}/{name}");
                files.push(PathBuf::from(&path));
                loader = loader.with_file(path, body);
            }
            "std" => loader = loader.with_std(name, body),
            _ => {}
        }
    }
    let mut builder = HostBuilder::new(loader.clone());
    for (kind, name, body) in sections {
        match kind.as_str() {
            "file" | "std" => {}
            "prelude" => builder.prelude.push(Source::new(name, body)),
            "part" => builder.implicit_parts.push(Source::new(name, body)),
            "host" => builder.host_modules.push(HostModule {
                path: name,
                source: body,
            }),
            _ => panic!("unknown section kind {kind:?}"),
        }
    }
    let import_roots = vec![ImportRoot::new(ROOT_DIR)];
    let mut root = RootSpec::new("Root", files.into_iter().take(1).collect(), import_roots);
    let mut limits = Limits::default();
    let (mut hosted, mut selections, mut calls) = (false, Vec::new(), Vec::new());
    for option in options {
        let (name, rest) = option.split_once(' ').unwrap_or((option, ""));
        let words: Vec<&str> = rest.split_whitespace().collect();
        match (name, words.as_slice()) {
            ("root", [name]) => root.root_struct = Some((*name).to_owned()),
            ("library", []) => root.root_struct = None,
            ("script", []) => root.profile = Profile::Script,
            ("entries", paths) => {
                let path = |p: &&str| Path::new(&format!("{ROOT_DIR}/{p}")).to_path_buf();
                root.entries = paths.iter().map(path).collect();
            }
            ("symbol", [name, constructor, flags @ ..]) => builder.symbols.push(SymbolType {
                name: (*name).to_owned(),
                words: flags.contains(&"words"),
                strings: flags.contains(&"strings"),
                constructor: (*constructor).to_owned(),
                parse: lowercase,
                values: Vec::new(),
                complete: false,
                values_from: None,
            }),
            ("implicit", [target]) => builder.implicit_refs.push(ImplicitRefs {
                target: (*target).to_owned(),
                labels: user_groups,
            }),
            ("render", _) => {}
            ("steps", [n]) => limits.steps = n.parse().expect("a step limit"),
            ("host", []) => {
                hosted = true;
                host_functions(&mut builder);
            }
            ("opaque", fields) => {
                root.opaque = fields
                    .iter()
                    .filter_map(|field| field.split_once('.'))
                    .map(|(name, field)| FieldName::new(name, field))
                    .collect();
            }
            ("select", paths) => selections.push(
                paths
                    .iter()
                    .map(|path| path.parse().expect("a path to select"))
                    .collect(),
            ),
            ("call", [name, ..]) => {
                calls.push(((*name).to_owned(), rest[name.len()..].trim().to_owned()))
            }
            _ => panic!("unknown option {option:?}"),
        }
    }
    Subject {
        host: builder.build().expect("the host of a program is valid"),
        loader,
        root,
        limits,
        hosted,
        selections,
        calls,
    }
}
