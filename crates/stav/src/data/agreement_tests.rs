//! Random schemas and documents, read by the reader and by an evaluation.

use std::cell::RefCell;

use proptest::prelude::*;

use super::*;
use crate::check::builtins::PRIORITY_MARKERS;
use crate::render::stav::directive;
use crate::token::TokenKind;
use crate::value::string_literal;

/// A stream of decisions, which proptest shrinks to fewer and smaller ones.
#[derive(Debug, Clone)]
struct Choices {
    seeds: Vec<u32>,
    at: usize,
}

impl Choices {
    fn new(seeds: Vec<u32>) -> Self {
        Self { seeds, at: 0 }
    }

    fn next(&mut self) -> u32 {
        self.at += 1;
        self.seeds.get(self.at - 1).copied().unwrap_or(0)
    }

    fn below(&mut self, n: usize) -> usize {
        self.next() as usize % n
    }

    /// Decides for the unusual case, once in `n` times.
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == n - 1
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

#[derive(Debug, Clone)]
enum Ty {
    Bool,
    Int(Option<(i64, i64)>),
    Float(bool),
    Str(&'static str),
    Bytes,
    List(Box<Ty>, bool),
    Set(Box<Ty>),
    Map(Option<usize>, Box<Ty>, bool),
    Option(Box<Ty>),
    Struct(usize),
    Sum(usize),
    /// The generic struct `Pair<T>`.
    Pair(Box<Ty>),
    /// The generic sum type `Slot<T>`.
    Slot(Box<Ty>),
    /// The built-in `Result<T, Str>`.
    Result(Box<Ty>),
}

#[derive(Debug, Clone)]
struct Member {
    name: String,
    ty: Ty,
    default: Option<String>,
    hidden: bool,
    key: Option<String>,
}

#[derive(Debug, Clone)]
struct Choice {
    name: String,
    params: Option<Vec<Member>>,
}

#[derive(Debug, Clone)]
struct Model {
    structs: Vec<Vec<Member>>,
    sums: Vec<Vec<Choice>>,
    /// The functions of the prelude, which take the bare names of variants.
    functions: Vec<&'static str>,
    root: Vec<Member>,
    /// The edition of the documents, whose keywords they quote.
    edition: Edition,
}

const FIELDS: [&str; 10] = [
    "a", "b2", "probe", "removed", "exact", "map", "x-y", "v.1", "remove", "_",
];
const PARAMS: [&str; 6] = ["n", "value", "m-1", "path", "exact", "z"];
const VARIANTS: [&str; 12] = [
    "remove", "path", "default", "force", "exact", "none.1", "length", "ok", "item", "x-y", "map",
    "B",
];
const TEXTS: [&str; 14] = [
    "",
    "a",
    "ab",
    "abc",
    "z",
    "\u{e9}",
    "line\nbreak",
    "# {",
    "#{x}",
    "\\\"",
    "\r\0\u{7}",
    "a longer text without anything special in it",
    "a longer text with a \t tab and an \u{1f431} at its end#",
    "ports.\"x\"",
];

fn floats(c: &mut Choices) -> f64 {
    match c.below(8) {
        0 => 0.0,
        1 => 0.5,
        2 => 1.0,
        3 => 2.0,
        4 => 1e300,
        5 => 5e-324,
        6 => f64::MAX,
        _ => f64::from(c.next()) / 7.0,
    }
}

impl Model {
    fn generate(c: &mut Choices, edition: Edition) -> Self {
        let mut model = Self {
            structs: Vec::new(),
            sums: Vec::new(),
            functions: Vec::new(),
            root: Vec::new(),
            edition,
        };
        for name in ["ok", "item", "remove"] {
            if c.one_in(5) {
                model.functions.push(name);
            }
        }
        for _ in 0..c.below(3) {
            let nullary = c.one_in(2);
            let count = 1 + c.below(4);
            let names = distinct(c, &VARIANTS, count);
            let variants = names
                .into_iter()
                .map(|name| {
                    let payload = !nullary && !PRIORITY_MARKERS.contains(&&*name);
                    let params = (payload && c.one_in(2)).then(|| model.members(c, &PARAMS, false));
                    Choice { name, params }
                })
                .collect();
            model.sums.push(variants);
        }
        for _ in 0..c.below(3) {
            let fields = model.members(c, &FIELDS, true);
            model.structs.push(fields);
        }
        model.root = model.members(c, &FIELDS, true);
        model
    }

    fn members(&self, c: &mut Choices, names: &[&str], fields: bool) -> Vec<Member> {
        let count = c.below(5);
        let names = distinct(c, names, count);
        let mut members = Vec::new();
        for name in names {
            let ty = self.ty(c, 3);
            let hidden = fields && c.one_in(8);
            let mut clean = true;
            let default = (hidden || c.one_in(3)).then(|| {
                Writer {
                    model: self,
                    clean: &mut clean,
                    faults: false,
                }
                .value(c, &ty, true, false)
            });
            let key = (fields && c.one_in(6)).then(|| format!("{name} key"));
            members.push(Member {
                name,
                ty,
                default,
                hidden,
                key,
            });
        }
        members
    }

    fn ty(&self, c: &mut Choices, depth: usize) -> Ty {
        let kinds = if depth == 0 { 5 } else { 14 };
        let inner = |c: &mut Choices| Box::new(self.ty(c, depth - 1));
        match c.below(kinds) {
            0 => Ty::Bool,
            1 => Ty::Int(c.one_in(2).then_some((-3, 9))),
            2 => Ty::Float(c.one_in(2)),
            3 => {
                let rules = c.pick(&["", "1..=3", "nonEmpty", "matches(\"[a-z]*\")"]);
                Ty::Str(rules)
            }
            4 => Ty::Bytes,
            5 => Ty::List(inner(c), c.one_in(3)),
            6 => Ty::Set(Box::new(match c.below(4) {
                0 => Ty::Bool,
                1 => Ty::Int(c.one_in(2).then_some((-3, 9))),
                2 => Ty::Str(""),
                _ => self.nullary(c).map_or(Ty::Bool, Ty::Sum),
            })),
            7 => {
                let key = if c.one_in(3) { self.nullary(c) } else { None };
                Ty::Map(key, inner(c), c.one_in(3))
            }
            8 => match *inner(c) {
                Ty::Option(inner) => Ty::Option(inner),
                other => Ty::Option(Box::new(other)),
            },
            9 if !self.structs.is_empty() => Ty::Struct(c.below(self.structs.len())),
            10 if !self.sums.is_empty() => Ty::Sum(c.below(self.sums.len())),
            11 => Ty::Pair(inner(c)),
            12 => Ty::Slot(inner(c)),
            13 => Ty::Result(inner(c)),
            _ => Ty::Bool,
        }
    }

    fn nullary(&self, c: &mut Choices) -> Option<usize> {
        let is_nullary = |sum: &usize| self.sums[*sum].iter().all(|v| v.params.is_none());
        let found: Vec<usize> = (0..self.sums.len()).filter(is_nullary).collect();
        (!found.is_empty()).then(|| *c.pick(&found))
    }

    fn type_text(&self, ty: &Ty) -> String {
        match ty {
            Ty::Bool => "Bool".into(),
            Ty::Int(None) => "Int".into(),
            Ty::Int(Some((low, high))) => format!("Int where {low}..={high}"),
            Ty::Float(false) => "Float".into(),
            Ty::Float(true) => "Float where 0..2.0".into(),
            Ty::Str("") => "Str".into(),
            Ty::Str(rule) => format!("Str where {rule}"),
            Ty::Bytes => "Bytes".into(),
            Ty::List(item, false) => format!("List<{}>", self.type_text(item)),
            Ty::List(item, true) => format!("List<{}> where 1..=2", self.type_text(item)),
            Ty::Set(item) => format!("Set<{}>", self.type_text(item)),
            Ty::Map(key, value, rule) => {
                let key = key.map_or("Str".to_owned(), |sum| format!("E{sum}"));
                let rule = if *rule { " where nonEmpty" } else { "" };
                format!("Map<{key}, {}>{rule}", self.type_text(value))
            }
            Ty::Option(inner) => format!("Option<{}>", self.type_text(inner)),
            Ty::Struct(index) => format!("S{index}"),
            Ty::Sum(index) => format!("E{index}"),
            Ty::Pair(inner) => format!("Pair<{}>", self.type_text(inner)),
            Ty::Slot(inner) => format!("Slot<{}>", self.type_text(inner)),
            Ty::Result(inner) => format!("Result<{}, Str>", self.type_text(inner)),
        }
    }

    fn members_text(&self, members: &[Member], separator: &str) -> String {
        let text = |member: &Member| {
            let hidden = if member.hidden { "hidden " } else { "" };
            let key = member.key.as_ref();
            let key = key.map_or(String::new(), |key| format!(" as {}", string_literal(key)));
            let default = member.default.as_ref();
            let default = default.map_or(String::new(), |text| format!(" = {text}"));
            let ty = self.type_text(&member.ty);
            format!("{hidden}{}: {ty}{key}{default}", member.name)
        };
        members.iter().map(text).collect::<Vec<_>>().join(separator)
    }

    fn text(&self) -> String {
        let mut out = String::from(
            "struct Pair<T> { left: T, right: List<T> = [] }\ntype Slot<T> = full(v: T) | free\n",
        );
        for name in &self.functions {
            out.push_str(&format!("fn {name}(x: Int) -> Int = x\n"));
        }
        for (i, variants) in self.sums.iter().enumerate() {
            let text = |variant: &Choice| match &variant.params {
                Some(params) => format!("{}({})", variant.name, self.members_text(params, ", ")),
                None => variant.name.clone(),
            };
            let variants: Vec<String> = variants.iter().map(text).collect();
            out.push_str(&format!("type E{i} = | {}\n", variants.join(" | ")));
        }
        for (i, fields) in self.structs.iter().enumerate() {
            out.push_str(&format!(
                "struct S{i} {{\n{}\n}}\n",
                self.members_text(fields, "\n")
            ));
        }
        out.push_str(&format!(
            "struct Root {{\n{}\n}}\n",
            self.members_text(&self.root, "\n")
        ));
        out
    }
}

fn distinct(c: &mut Choices, names: &[&str], count: usize) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for _ in 0..count {
        let name = *c.pick(names);
        if !found.iter().any(|n| n == name) {
            found.push(name.to_owned());
        }
    }
    found
}

/// Writes values as documents hold them, with a free layout.
struct Writer<'a> {
    model: &'a Model,
    /// Whether everything written so far is valid.
    clean: &'a mut bool,
    /// Whether to break a rule now and then.
    faults: bool,
}

impl Writer<'_> {
    fn fault(&mut self, c: &mut Choices) -> bool {
        let fault = self.faults && c.one_in(60);
        *self.clean &= !fault;
        fault
    }

    fn space(&self, c: &mut Choices, lines: bool) -> &'static str {
        match c.below(8) {
            6 if lines => "\n",
            7 if lines => " \n\t",
            5 => "\t ",
            4 => "",
            _ => " ",
        }
    }

    fn document(&mut self, c: &mut Choices) -> String {
        let mut out = directive(self.model.edition);
        out.push_str(self.space(c, true));
        let mut fields: Vec<String> = Vec::new();
        for member in &self.model.root {
            let Some(name) = self.given(c, member) else {
                continue;
            };
            let exact = match &member.ty {
                Ty::Option(inner) => self.takes_exact(inner),
                ty => self.takes_exact(ty),
            } != self.fault(c);
            let value = self.value(c, &member.ty, true, exact);
            let value = match exact {
                true => {
                    let comma = if c.one_in(4) { "," } else { "" };
                    let (a, b, d) = (
                        self.space(c, true),
                        self.space(c, true),
                        self.space(c, true),
                    );
                    let gap = if c.one_in(6) { " " } else { "" };
                    format!("exact{gap}({a}{value}{b}{comma}{d})")
                }
                false => value,
            };
            fields.push(format!(
                "{name}{}={}{value}",
                self.space(c, false),
                self.space(c, true)
            ));
        }
        self.disorder(c, &mut fields);
        for field in fields {
            let end = *c.pick(&["\n", "\n", "\n", ",\n", "\n,", " , "]);
            out.push_str(&field);
            out.push_str(end);
        }
        out
    }

    fn takes_exact(&self, ty: &Ty) -> bool {
        match ty {
            Ty::List(..) | Ty::Set(_) | Ty::Map(..) | Ty::Struct(_) => true,
            Ty::Pair(_) | Ty::Slot(_) | Ty::Result(_) => true,
            Ty::Sum(sum) => self.model.sums[*sum].iter().any(|v| v.params.is_some()),
            _ => false,
        }
    }

    /// Returns the name of a field that the document sets, as it writes it.
    fn given(&mut self, c: &mut Choices, member: &Member) -> Option<String> {
        if member.hidden && !self.fault(c) {
            return None;
        }
        let optional = member.default.is_some() || matches!(member.ty, Ty::Option(_));
        if (optional && c.one_in(3)) || self.fault(c) {
            return None;
        }
        let keyword = TokenKind::keyword(&member.name, self.model.edition).is_some();
        let quoted = keyword != self.fault(c);
        Some(match quoted {
            true => string_literal(&member.name),
            false => member.name.clone(),
        })
    }

    /// Breaks the order of `items` or repeats one, as a fault.
    fn disorder(&mut self, c: &mut Choices, items: &mut [String]) {
        if items.len() > 1 && self.fault(c) {
            let index = c.below(items.len() - 1);
            match c.one_in(2) {
                true => items.swap(index, index + 1),
                false => items[index + 1] = items[index].clone(),
            }
        }
    }

    fn sequence(
        &mut self,
        c: &mut Choices,
        brackets: (char, char),
        mut items: Vec<String>,
    ) -> String {
        self.disorder(c, &mut items);
        let parens = brackets.0 == '(';
        let mut out = String::from(brackets.0);
        out.push_str(self.space(c, true));
        let last = items.len();
        for (i, item) in items.into_iter().enumerate() {
            out.push_str(&item);
            let end = match (i + 1 == last, parens) {
                (true, _) => *c.pick(&["", "", " ", "\n", ",", ", ", "\n,\n"]),
                (false, true) => *c.pick(&[", ", ",", "\n,\n"]),
                (false, false) => *c.pick(&[", ", ",", "\n", ",\n", "\n\n, \n"]),
            };
            out.push_str(end);
        }
        out.push(brackets.1);
        out
    }

    fn members(
        &mut self,
        c: &mut Choices,
        members: &[Member],
        parens: bool,
        all: bool,
    ) -> Vec<String> {
        let mut items = Vec::new();
        for member in members {
            let name = match all {
                true => Some(member.name.clone()),
                false => self.given(c, member),
            };
            if let Some(name) = name {
                let value = self.value(c, &member.ty, false, parens);
                items.push(format!(
                    "{name}{}={}{value}",
                    self.space(c, parens),
                    self.space(c, true)
                ));
            }
        }
        items
    }

    fn string(&mut self, c: &mut Choices, text: &str) -> String {
        match c.one_in(6) {
            true => {
                let escapes = text.chars().map(|ch| format!("\\u{{{:x}}}", u32::from(ch)));
                format!("\"{}\"", escapes.collect::<String>())
            }
            false => string_literal(text),
        }
    }

    fn variant(
        &mut self,
        c: &mut Choices,
        ty: &str,
        variants: &[Choice],
        attribute: bool,
        parens: bool,
    ) -> String {
        let choice = c.pick(variants);
        let name = choice.name.as_str();
        let params = choice.params.as_deref();
        let marker = name == "path";
        let removal = name == "remove" && attribute;
        let reserved = params.is_some_and(|p| marker || (removal && p.len() == 1));
        let bare = !(reserved || self.model.functions.contains(&name)) != self.fault(c);
        let mut out = match bare {
            true => name.to_owned(),
            false => format!("{ty}{}.{}{name}", self.space(c, true), self.space(c, true)),
        };
        if let Some(params) = params {
            let all = removal && !self.fault(c);
            let args = self.members(c, params, true, all);
            out.push_str(if c.one_in(8) {
                self.space(c, parens)
            } else {
                ""
            });
            out.push_str(&self.sequence(c, ('(', ')'), args));
        }
        out
    }

    fn value(&mut self, c: &mut Choices, ty: &Ty, attribute: bool, parens: bool) -> String {
        match ty {
            Ty::Bool => c.pick(&["false", "true"]).to_string(),
            Ty::Int(range) => {
                let n = match (range, self.fault(c)) {
                    (Some((low, high)), false) => low + c.below((high - low + 1) as usize) as i64,
                    (None, false) => *c.pick(&[0, 1, -1, 8080, i64::MAX, -i64::MAX, i64::MIN]),
                    (_, true) => {
                        return c
                            .pick(&["10", "-4", "1.0", "01", "9223372036854775808", "0x1"])
                            .to_string();
                    }
                };
                match n {
                    i64::MIN => format!(
                        "({}-9223372036854775807{}- 1)",
                        self.space(c, true),
                        self.space(c, true)
                    ),
                    n => n.to_string(),
                }
            }
            Ty::Float(range) => match (range, self.fault(c)) {
                (true, false) => c
                    .pick(&["0.0", "-0.0", "1.5", "1e0", "1.99E-1"])
                    .to_string(),
                (false, false) => {
                    let sign = if c.one_in(3) { "-" } else { "" };
                    format!("{sign}{:?}", floats(c))
                }
                (_, true) => c
                    .pick(&["1", "2.0", "1e999", "-0.1", "1.", "1.5.2"])
                    .to_string(),
            },
            Ty::Str(rule) => {
                let valid: &[&str] = match *rule {
                    _ if self.fault(c) => &["\u{e9}bcd", "", "ABC", "a\n"],
                    "1..=3" => &["a", "ab", "\u{e9}\u{e9}\u{e9}"],
                    "nonEmpty" => &TEXTS[1..],
                    "" => &TEXTS,
                    _ => &["", "a", "xyz"],
                };
                let text = *c.pick(valid);
                self.string(c, text)
            }
            Ty::Bytes => match self.fault(c) {
                false => c
                    .pick(&["b\"\"", "b\"a\\x00\"", "b64\"AAEC\"", "b64\"\""])
                    .to_string(),
                true => c
                    .pick(&["b\"\\n\"", "b64\"A\"", "\"\"", "b\"\u{e9}\""])
                    .to_string(),
            },
            Ty::List(item, rule) => {
                let count = if *rule { 1 + c.below(2) } else { c.below(4) };
                let count = if self.fault(c) { 0 } else { count };
                let items = (0..count)
                    .map(|_| self.value(c, item, false, false))
                    .collect();
                self.sequence(c, ('[', ']'), items)
            }
            Ty::Set(item) => {
                let items: Vec<String> = match &**item {
                    Ty::Int(_) => {
                        let mut items: Vec<i64> =
                            (0..c.below(4)).map(|_| c.below(9) as i64 - 3).collect();
                        items.sort_unstable();
                        items.dedup();
                        items.iter().map(i64::to_string).collect()
                    }
                    Ty::Str(_) => self.keys(c),
                    Ty::Sum(sum) => {
                        let ty = format!("E{sum}");
                        let variants = &self.model.sums[*sum];
                        let chosen: Vec<&Choice> =
                            variants.iter().filter(|_| c.one_in(2)).collect();
                        let text = |v: &Choice| {
                            self.variant(c, &ty, std::slice::from_ref(v), false, false)
                        };
                        chosen.into_iter().map(text).collect()
                    }
                    _ => ["false", "true"]
                        .iter()
                        .filter(|_| c.one_in(2))
                        .map(|b| b.to_string())
                        .collect(),
                };
                self.sequence(c, ('[', ']'), items)
            }
            Ty::Map(key, value, rule) => {
                let mut keys: Vec<String> = match key {
                    Some(sum) => {
                        let variants = self.model.sums[*sum].iter();
                        let chosen: Vec<&Choice> = variants.filter(|_| c.one_in(2)).collect();
                        chosen
                            .into_iter()
                            .map(|v| string_literal(&v.name))
                            .collect()
                    }
                    None => self.keys(c),
                };
                if *rule && keys.is_empty() && !self.fault(c) {
                    let name = key.map_or("k", |sum| &self.model.sums[sum][0].name);
                    keys.push(string_literal(name));
                }
                let entries = keys
                    .into_iter()
                    .map(|key| {
                        let value = self.value(c, value, false, false);
                        format!(
                            "{key}{}={}{value}",
                            self.space(c, false),
                            self.space(c, true)
                        )
                    })
                    .collect();
                self.sequence(c, ('{', '}'), entries)
            }
            Ty::Option(inner) => match c.one_in(3) {
                true => "none".into(),
                false => self.value(c, inner, attribute, parens),
            },
            Ty::Struct(index) => {
                let fields = self.members(c, &self.model.structs[*index], false, false);
                self.sequence(c, ('{', '}'), fields)
            }
            Ty::Pair(inner) => {
                let list = Ty::List(inner.clone(), false);
                let fields = [
                    member("left", inner, None),
                    member("right", &list, Some("[]")),
                ];
                let fields = self.members(c, &fields, false, false);
                self.sequence(c, ('{', '}'), fields)
            }
            Ty::Sum(index) => self.variant(
                c,
                &format!("E{index}"),
                &self.model.sums[*index],
                attribute,
                parens,
            ),
            Ty::Slot(inner) => {
                let full = Choice {
                    name: "full".into(),
                    params: Some(vec![member("v", inner, None)]),
                };
                let free = Choice {
                    name: "free".into(),
                    params: None,
                };
                self.variant(c, "Slot", &[full, free], attribute, parens)
            }
            Ty::Result(inner) => {
                let ok = Choice {
                    name: "ok".into(),
                    params: Some(vec![member("value", inner, None)]),
                };
                let error = Choice {
                    name: "err".into(),
                    params: Some(vec![member("error", &Ty::Str(""), None)]),
                };
                self.variant(c, "Result", &[ok, error], attribute, parens)
            }
        }
    }

    /// Returns different keys in order, spelled as string literals.
    fn keys(&mut self, c: &mut Choices) -> Vec<String> {
        let mut keys: Vec<&str> = (0..c.below(4)).map(|_| *c.pick(&TEXTS)).collect();
        keys.sort_unstable();
        keys.dedup();
        keys.into_iter().map(|key| self.string(c, key)).collect()
    }
}

fn member(name: &str, ty: &Ty, default: Option<&str>) -> Member {
    Member {
        name: name.into(),
        ty: ty.clone(),
        default: default.map(Into::into),
        hidden: false,
        key: None,
    }
}

fn choices() -> impl Strategy<Value = Choices> {
    proptest::collection::vec(any::<u32>(), 0..3000).prop_map(Choices::new)
}

/// Asserts that an evaluation gives what the reader read, if it did.
fn agree(schema: &str, reader: &DataReader, text: &str) -> bool {
    let read = match reader.read::<Seen>(text) {
        Ok(read) => read,
        Err(error) => {
            let place = text.get(error.span().range());
            assert!(place.is_some(), "{error:?}\n{schema}\n{text}");
            return false;
        }
    };
    assert_eq!(Ok(read), evaluated(schema, text), "\n{schema}\n{text}");
    true
}

/// Changes a few bytes or tokens of `text`.
fn mutated(c: &mut Choices, text: &str) -> String {
    let tokens = crate::lex(text).tokens;
    let mut parts: Vec<&str> = tokens.iter().map(|t| t.text(text)).collect();
    let (a, b) = (c.below(parts.len()), c.below(parts.len()));
    let mut bytes = text.as_bytes().to_vec();
    let at = c.below(bytes.len() + 1);
    let inserted = *c.pick(b"\n ,=()[]{}\"\\#.-0129eabx_\r");
    match c.below(9) {
        0 => parts.swap(a, b),
        1 => parts[a] = "",
        2 => parts.insert(a, parts[b]),
        3 => parts.truncate(a),
        4 => bytes.insert(at, inserted),
        _ if at == bytes.len() => {}
        5 => drop(bytes.remove(at)),
        6 => bytes[at] = inserted,
        7 => bytes.truncate(at),
        _ => bytes.insert(at, bytes[at]),
    }
    match bytes == text.as_bytes() {
        true => parts.concat(),
        false => String::from_utf8(bytes).unwrap_or_default(),
    }
}

thread_local! {
    /// What the next [`Wild`] asks for.
    static PLAN: RefCell<Choices> = const { RefCell::new(Choices { seeds: Vec::new(), at: 0 }) };
}

fn plan(n: usize) -> usize {
    PLAN.with_borrow_mut(|c| c.below(n))
}

/// A type that asks for its value in random ways, stops early, leaves values
/// unread and swallows errors. It holds a trace of what it was given.
#[derive(Debug, PartialEq)]
struct Wild(String);

impl<'de, const LENIENT: bool> Deserialize<'de> for Asks<LENIENT> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = WildVisitor::<LENIENT>;
        let wild = match plan(17) {
            1 => d.deserialize_option(v),
            2 => d.deserialize_seq(v),
            3 => d.deserialize_tuple(plan(4), v),
            4 => d.deserialize_string(v),
            5 => d.deserialize_byte_buf(v),
            6 => d.deserialize_bytes(v),
            7 => d.deserialize_newtype_struct("N", v),
            8 | 9 => d.deserialize_enum("E", &[], v),
            10 => d.deserialize_struct("S", &[], v),
            11 => d.deserialize_ignored_any(v),
            12 => return Ok(Self(Wild("untouched".into()))),
            13 => d.deserialize_tuple_struct("T", plan(4), v),
            14 if LENIENT => Ok(match Lenient::<Self>::deserialize(d)? {
                Lenient::Valid(Self(Wild(text))) => Wild(format!("valid {text}")),
                Lenient::Refused(_) => Wild("refused".into()),
            }),
            _ => d.deserialize_any(v),
        };
        wild.map(Self)
    }
}

#[derive(Debug, PartialEq)]
struct Asks<const LENIENT: bool>(Wild);

struct WildVisitor<const LENIENT: bool>;

impl<'de, const LENIENT: bool> Visitor<'de> for WildVisitor<LENIENT> {
    type Value = Wild;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("what it asks for")
    }

    fn visit_unit<E>(self) -> Result<Wild, E> {
        Ok(Wild("unit".into()))
    }

    fn visit_none<E>(self) -> Result<Wild, E> {
        Ok(Wild("none".into()))
    }

    fn visit_bool<E>(self, v: bool) -> Result<Wild, E> {
        Ok(Wild(v.to_string()))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Wild, E> {
        Ok(Wild(v.to_string()))
    }

    fn visit_u8<E>(self, v: u8) -> Result<Wild, E> {
        Ok(Wild(format!("byte {v}")))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Wild, E> {
        Ok(Wild(format!("{v:?}")))
    }

    fn visit_str<E>(self, v: &str) -> Result<Wild, E> {
        Ok(Wild(format!("{v:?}")))
    }

    fn visit_bytes<E>(self, v: &[u8]) -> Result<Wild, E> {
        Ok(Wild(format!("bytes {v:?}")))
    }

    fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Wild, E> {
        Ok(Wild(format!("owned bytes {v:?}")))
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Wild, D::Error> {
        Ok(Wild(format!(
            "some {}",
            Asks::<LENIENT>::deserialize(d)?.0.0
        )))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<Wild, D::Error> {
        Ok(Wild(format!(
            "newtype {}",
            Asks::<LENIENT>::deserialize(d)?.0.0
        )))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Wild, A::Error> {
        let mut trace = String::from("[");
        for _ in 0..[9, 9, 2, 1, 0][plan(5)] {
            match seq.next_element::<Asks<LENIENT>>() {
                Ok(Some(item)) => trace.push_str(&item.0.0),
                Ok(None) => return Ok(Wild(trace + "]")),
                Err(_) if plan(2) == 0 => trace.push('!'),
                Err(error) => return Err(error),
            }
            trace.push(',');
        }
        Ok(Wild(trace))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Wild, A::Error> {
        let mut trace = String::from("{");
        for _ in 0..[9, 9, 2, 1, 0][plan(5)] {
            match map.next_key::<Asks<LENIENT>>() {
                Ok(Some(key)) => trace.push_str(&key.0.0),
                Ok(None) => return Ok(Wild(trace + "}")),
                Err(_) if plan(2) == 0 => trace.push('!'),
                Err(error) => return Err(error),
            }
            trace.push('=');
            if plan(6) == 5 {
                continue;
            }
            match map.next_value::<Asks<LENIENT>>() {
                Ok(value) => trace.push_str(&value.0.0),
                Err(_) if plan(2) == 0 => trace.push('!'),
                Err(error) => return Err(error),
            }
            trace.push(',');
        }
        Ok(Wild(trace))
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Wild, A::Error> {
        let (name, variant) = data.variant::<String>()?;
        let content = match plan(6) {
            0 => variant.unit_variant().map(|()| Wild("()".into()))?,
            1 => variant.tuple_variant(plan(3), self)?,
            2 => variant.struct_variant(&[], self)?,
            3 => return Ok(Wild(format!("{name} untouched"))),
            _ => variant.newtype_variant::<Asks<LENIENT>>()?.0,
        };
        Ok(Wild(format!("{name} {}", content.0)))
    }
}

/// Reads `text` in both ways into a type that asks for the same things.
fn agree_wildly(c: &mut Choices, schema: &str, reader: &DataReader, text: &str) {
    let seeds: Vec<u32> = (0..64).map(|_| c.next()).collect();
    let start = || PLAN.set(Choices::new(seeds.clone()));
    start();
    if reader.read::<IgnoredAny>(text).is_err() {
        let read = reader.read::<Asks<false>>(text);
        assert!(read.is_err(), "{read:?}\n{schema}\n{text}");
        return;
    }
    let read = reader.read::<Asks<true>>(text);
    start();
    let expected = evaluated::<Asks<true>>(schema, text);
    match (&read, &expected) {
        (Ok(read), Ok(expected)) => assert_eq!(read, expected, "{schema}\n{text}"),
        (Err(_), Err(_)) => {}
        _ => panic!("{read:?}\n{expected:?}\n{schema}\n{text}"),
    }
}

proptest! {
    #[test]
    fn a_document_reads_as_it_evaluates(mut c in choices()) {
        let edition = if c.one_in(4) { Edition::PROBE } else { Edition::FIRST };
        let model = Model::generate(&mut c, edition);
        let schema = model.text();
        let checked = program(&schema, "");
        let reader = checked.data_reader(model.edition);
        let reader = reader.unwrap_or_else(|e| panic!("{e}\n{schema}"));
        for faults in [false, true, true] {
            let mut clean = true;
            let mut writer = Writer { model: &model, clean: &mut clean, faults };
            let text = writer.document(&mut c);
            if clean && let Err(e) = reader.read::<IgnoredAny>(&text) {
                panic!("{e} at {:?}\n{schema}\n{text}", e.span());
            }
            agree(&schema, &reader, &text);
            for _ in 0..3 {
                agree_wildly(&mut c, &schema, &reader, &text);
            }
            for _ in 0..12 {
                let text = mutated(&mut c, &text);
                agree(&schema, &reader, &text);
                agree_wildly(&mut c, &schema, &reader, &text);
            }
            if clean {
                let evaluated = program(&schema, &text).eval(&Limits::default());
                let evaluated = evaluated.unwrap_or_else(|e| panic!("{e}\n{schema}\n{text}"));
                let out = std::path::Path::new("app/out.stav");
                let limits = Limits::default();
                let written = checked.render_stav(out, evaluated.value(), &limits, model.edition);
                let written = written.unwrap_or_else(|e| panic!("{e}\n{schema}\n{text}"));
                let read = agree(&schema, &reader, &written);
                prop_assert!(read, "\n{}\n{}", schema, written);
                let needed = reader.limits_for(&written, evaluated.value());
                let needed = needed.unwrap_or_else(|| panic!("no proof\n{schema}\n{written}"));
                if let Err(e) = program(&schema, &written).eval(&needed) {
                    panic!("{e}\n{needed:?}\n{schema}\n{written}");
                }
            }
        }
    }

    /// Each entry of a map reads as in a map of its own, whatever is wrong
    /// with the others, and only the grammar of an entry fails the whole.
    #[test]
    fn a_lenient_entry_reads_as_on_its_own(mut c in choices()) {
        let mut model = Model::generate(&mut c, Edition::FIRST);
        let ty = model.ty(&mut c, 3);
        model.root = vec![member("m", &Ty::Map(None, Box::new(ty.clone()), false), Some("{}"))];
        let schema = model.text();
        let reader = reader(&schema);
        let entries: Vec<String> = (0..4)
            .map(|_| {
                let mut writer = Writer { model: &model, clean: &mut true, faults: true };
                let text = writer.value(&mut c, &ty, false, false);
                if c.one_in(2) { mutated(&mut c, &text) } else { text }
            })
            .collect();
        let read = |entries: &[String]| {
            let entries = entries.iter().enumerate();
            let entries: String = entries.map(|(i, text)| format!("\"{i}\" = {text}\n")).collect();
            let text = format!("m = exact({{\n{entries}}})");
            let plain = reader.read::<BTreeMap<String, Seen>>(&text);
            let read = reader.read::<BTreeMap<String, BTreeMap<String, Lenient<Seen>>>>(&text);
            (plain, read.map(|mut root| root.remove("m").unwrap_or_default()), text)
        };
        let mut alone = Vec::new();
        for entry in &entries {
            let (plain, lenient, text) = read(std::slice::from_ref(entry));
            if let Ok(plain) = &plain {
                let expected = evaluated::<BTreeMap<String, Seen>>(&schema, &text);
                prop_assert_eq!(Ok(plain), expected.as_ref(), "{}\n{}", schema, text);
            }
            let Ok(mut lenient) = lenient else {
                prop_assert!(plain.is_err(), "{}\n{}", schema, text);
                return Ok(());
            };
            if lenient.len() != 1 {
                return Ok(());
            }
            alone.extend(lenient.remove("0"));
            prop_assert_eq!(plain.is_ok(), matches!(alone.last(), Some(Lenient::Valid(_))));
        }
        let (_, together, text) = read(&entries);
        let together = together.unwrap_or_else(|e| panic!("{e}\n{schema}\n{text}"));
        prop_assert_eq!(together.len(), entries.len());
        for (one, other) in together.into_values().zip(alone) {
            match (one, other) {
                (Lenient::Refused(_), Lenient::Refused(_)) => {}
                (one, other) => prop_assert_eq!(one, other, "{}\n{}", schema, text),
            }
        }
    }
}
