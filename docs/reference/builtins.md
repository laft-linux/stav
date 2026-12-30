# Builtins

Built-in functions are in scope in every file without an import. For a generic builtin, the types of earlier arguments decide what later arguments are checked against. Every builtin is total. Where a result may not exist, such as the first element of an empty list, the builtin returns an `Option` instead of failing.

## Calling builtins

A builtin can also be called as a method: `"ab".len()` means `len("ab")`, as [calls](/reference/expressions#calls) describes.

Builtins take positional arguments only. A named argument or a wrong number of arguments is [`E0444`](/reference/error-codes#e0444).

<!-- file: named.stav -->

```stav
struct Root { text: Str = join(["a", "b"], sep = ",") }
```

<!-- run: check named.stav -->

```text
error[E0444]: `join` takes positional arguments only
  ┌─ named.stav:1:44
  │
1 │ struct Root { text: Str = join(["a", "b"], sep = ",") }
  │                                            ^^^^^^^^^
```

Builtins are not values. They cannot be stored in a `let`, passed as an argument or returned. Wrap one in a lambda to pass it on:

<!-- file: lambda.stav -->

```stav
struct Root { texts: List<Str> = map([1, 2], fn(n: Int) = toStr(n)) }
```

<!-- run: eval -o toml lambda.stav -->

```toml
texts = ["1", "2"]
```

Writing `map([1, 2], toStr)` instead is [`E0302`](/reference/error-codes#e0302), because `toStr` is not a name in scope.

The signatures below use type parameters such as `A` and `K` to show how the types of the arguments and the result relate. They are notation only. User functions cannot declare type parameters.

## Priority markers and failure

| Signature | Description |
|---|---|
| `default<T>(x: T) -> T` | Gives an attribute statement the `default` priority. |
| `force<T>(x: T) -> T` | Gives an attribute statement the `force` priority. |
| `exact<T>(x: T) -> T` | Gives an attribute statement the `exact` priority, which replaces the value as a whole. |
| `remove<A>(x: A) -> List<A>` | Removes the elements equal to `x` from a list or a set. |
| `fail<T>(message: Str) -> T` | Stops evaluation with [`E0608`](/reference/error-codes#e0608) and the message. |
| `path(s: Str) -> Path` | Builds a [`Path`](/reference/lexical-structure#path-literals) from a plain string literal. |

`default`, `force` and `exact` are valid only as the whole right side of an attribute statement, as in `port = default(8080)`. Anywhere else they are [`E0441`](/reference/error-codes#e0441). A call of a bare marker name is always the marker, even where a binding of that name is in scope, which is [`E0307`](/reference/error-codes#e0307). [Merging rules](/reference/merging) explains what the priorities do.

`remove` is valid only as the whole right side of an attribute of type `List<A>` or `Set<A>`. Anywhere else it is [`E0449`](/reference/error-codes#e0449). Unlike the markers, it is an ordinary builtin, so a binding or a top-level function named `remove` shadows it.

`path(...)` is reserved like the markers, not like `remove`. A call of the bare name `path` always builds a path from one plain string literal, even where a `let` or a parameter is called `path`, and a top-level function cannot have that name. [Path literals](/reference/lexical-structure#path-literals) describe it.

`fail` has the type its position expects, so it fits in any branch of an `if` or a `match`. Where nothing is expected, its type cannot be inferred ([`E0430`](/reference/error-codes#e0430)). Evaluation stops at the first `fail` it reaches, and the diagnostic shows the calls that led there.

<!-- file: fail.stav -->

```stav
type Mode = dev | prod

struct Root {
  mode: Mode = prod
  port: Int = port_for(self.mode)
}

fn port_for(mode: Mode) -> Int = match mode {
  dev  => 8080
  prod => fail("production needs an explicit port")
}
```

<!-- run: eval fail.stav -->

```text
error[E0608]: evaluation failed: production needs an explicit port
   ┌─ fail.stav:10:11
   │
 5 │   port: Int = port_for(self.mode)
   │               ------------------- in this call of `port_for`
   ·
10 │   prod => fail("production needs an explicit port")
   │           ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
```

## Conversion

| Signature | Description |
|---|---|
| `toStr<T>(x: T) -> Str` | The text of `x`, the same text that `#{x}` interpolates. `T` is `Str`, `Int`, `Float`, `Bool`, a sum type without payloads, a symbol type or `Ref<U>`. |
| `toFloat(x: Int) -> Float` | The nearest `Float`. |
| `toInt(x: Float) -> Int` | `x` truncated toward zero. A result outside the range of `Int` is [`E0601`](/reference/error-codes#e0601). |
| `encodeUtf8(s: Str) -> Bytes` | The UTF-8 bytes of `s`. |
| `decodeUtf8(b: Bytes) -> Result<Str, Str>` | `ok` with the decoded text for valid UTF-8, or `err` with a message for invalid UTF-8. |
| `parseInt(s: Str) -> Option<Int>` | The decimal integer in `s`, or `none`. |

For bare calls to `encodeUtf8` or `decodeUtf8`, a host symbol constructor of the same name takes precedence over the builtin. For method calls on an opaque value, a method of that name on the receiver's type takes precedence over the builtin.

`toStr` writes integers in decimal, floats in the shortest form that reads back as the same number, booleans as `true` or `false`, variants by name, symbols by their canonical text and references by their label. Any other type is [`E0421`](/reference/error-codes#e0421).

`parseInt` accepts ASCII digits with an optional leading `-` and nothing else: no `+`, no spaces, no separators and no other bases. A number outside the range of `Int` gives `none`.

The UTF-8 encoding of `é` takes two bytes. Cutting between them gives `err`.

<!-- file: utf8.stav -->

```stav
struct Root {
  length:    Int
  prefix:    Result<Str, Str>
  same:      Bool
  truncated: Result<Str, Str>
}

let bytes = encodeUtf8("café") ++ b"!"

length    = len(bytes)
prefix    = decodeUtf8(bytes[..5])
same      = bytes[3..5] == b64"w6k="
truncated = decodeUtf8(bytes[..4])
```

<!-- run: eval utf8.stav -->

```json
{
  "length": 6,
  "prefix": {
    "ok": {
      "value": "café"
    }
  },
  "same": true,
  "truncated": {
    "err": {
      "error": "invalid UTF-8 at byte 3"
    }
  }
}
```

<!-- file: conversion.stav -->

```stav
type Level = debug | info | warn

struct Root { results: Map<Str, Data> = {} }

results {
  toStr    = [toStr(42), toStr(1.5), toStr(true), toStr(Level.warn), toStr(1e-7)]
  toFloat  = toFloat(3)
  toInt    = [toInt(2.7), toInt(-2.7)]
  parseInt = [
    parseInt("42"),
    parseInt("-7"),
    parseInt("+7"),
    parseInt(" 1"),
    parseInt("99999999999999999999"),
  ]
}
```

<!-- run: eval -o yaml conversion.stav -->

```yaml
results:
  parseInt:
    - 42
    - -7
    - null
    - null
    - null
  toFloat: 3.0
  toInt:
    - 2
    - -2
  toStr:
    - "42"
    - "1.5"
    - "true"
    - warn
    - "1e-7"
```

## JSON and TOML

| Signature | Description |
|---|---|
| `parseJson<T>(s: Str) -> Result<T, Str>` | Parses `s` as a JSON document into a `T`, or gives `err` with the reason. |
| `parseToml<T>(s: Str) -> Result<T, Str>` | Parses `s` as a TOML document into a `T`, or gives `err` with the reason. |
| `toJson(x: Data) -> Str` | The canonical JSON text of `x`. |
| `fromData<T>(x: Data) -> Result<T, Str>` | Reads `x` as a `T`, or gives `err` with the reason. See [Reading data](#reading-data). |

`T` is not written in the call. It is the type that the position expects, so the result needs a declared type, which a field type or a `let` gives: `let issue: Result<Issue, Str> = parseJson(text)`. Where nothing is expected, the type cannot be inferred ([`E0430`](/reference/error-codes#e0430)). `T` holds no function, part or capability ([`E0412`](/reference/error-codes#e0412)), and no type parameter, because a document is checked against a type that is known where it is read ([`E0430`](/reference/error-codes#e0430)). Inside a function, `try` takes the value of an `ok` and returns the `err` to the caller, as for any other `Result`. With `??`, a [fallback](/reference/types#fallbacks) takes the place of the `err`, as in `parseJson(text) ?? {}`.

An object can supply a struct, map or payload variant. For a struct, each entry must match the output key of a visible field. Write the key declared with `as` for a renamed field. Omit hidden fields. Each omitted field, including a hidden one, takes its declared default or, for an `Option` without a default, `none`. A default that reads `self` sees the fields of the struct being built. If a hidden field needs a value and has no default, the result is `err` naming that field. An unknown key also gives `err`.

An array can supply a list or set, a string can supply a `Str`, and `null` supplies `none`. An `Int` requires an in-range integer. In JSON it must be written without a fraction or exponent. A `Float` accepts an integer and rounds it to the nearest representable float. A variant without a payload reads from its name. A variant with a payload reads from an object with one entry whose key is the variant name and whose value supplies every payload field. Neither format has a representation for `Path` or `Bytes`. Supplying a document value for either type gives `err`.

For a value `v` without paths or bytes, `parseJson(toJson(v))` gives `ok(v)` when its hidden fields have their default values and its symbol parsers preserve canonical text. At a `Data` position, the round trip preserves the canonical JSON. An integral `Float` there can read back as an `Int`, because its JSON spelling carries no type. Host values and dynamic call arguments continue to use source field names and may supply hidden fields.

<!-- file: documents.stav -->

```stav
struct Display { columns: Float as "width", hidden rows: Int = 24, height: Int = self.rows }
struct Issue { number: Int, title: Str, labels: List<Str>, state: IssueState = open }
type IssueState = open | closed
type Shape = circle(r: Int) | point

fn render() -> Str = let shape: Shape = circle(2) in toJson(shape)

struct Root {
  issue: Result<Issue, Str> = parseJson(r#"{"number": 7, "title": "a bug", "labels": ["cli"], "state": "closed"}"#)
  shape: Result<Shape, Str> = parseJson(r#"{"circle": {"r": 2}}"#)
  wrong: Result<Issue, Str> = parseJson(r#"{"number": "seven", "title": "a bug", "labels": []}"#)
  broken: Result<Issue, Str> = parseJson(r#"{"number": 7"#)
  settings: Result<Display, Str> = parseToml(r"""
    width = 80
    """)
  text: Str = render()
}
```

<!-- run: eval -o yaml documents.stav -->

```yaml
issue:
  ok:
    value:
      number: 7
      title: a bug
      labels:
        - cli
      state: closed
shape:
  ok:
    value:
      circle:
        r: 2
wrong:
  err:
    error: "at `number`, expected `Int`, found a `Str`"
broken:
  err:
    error: "expected `,` or `}` at line 1 column 13"
settings:
  ok:
    value:
      width: 80.0
      height: 24
text: "{\"circle\":{\"r\":2}}"
```

The error names the first value that does not fit, by its path in the document. For TOML, the line and the column come before it. A misspelled field or variant comes with the closest names, as in ``line 2, column 1: at `filesystem`, `Fs` has no field `raed`, did you mean `read`?``. A number outside the range of the expected numeric type also gives `err`. At a `Data` position, a JSON integer outside the range of `Int` fits only if it is the canonical spelling of a finite `Float`. A document that is not valid JSON gives an error that says what was expected and where, and one that is not valid TOML gives an error that starts with the line and the column. All are `err` values, so a program can handle them. A failed refinement stops evaluation with [`E0803`](/reference/error-codes#e0803). A failed struct check stops evaluation with [`E0806`](/reference/error-codes#e0806). Both name the path of the value. A TOML document may have at most 200 levels of tables and lists.

Parsing counts toward the [limits](/reference/totality#limits) like any other evaluation. A JSON document deeper than the depth limit is [`E0617`](/reference/error-codes#e0617). The bytes of its values count toward the size limit as they are read, and each value of a document is a step. The TOML reader builds a tree of its own first, whose bytes count too. A JSON object with one key twice takes the last value. TOML has no value for a datetime, so a document with one gives `err`.

A struct field with an opaque field is built by the parse, so the parse [reads the opaque field](/guide/self#defaults-in-constructed-values) when the struct holds one.

`toJson` writes canonical JSON as defined by RFC 8785: object keys in sorting order, no whitespace, one line and no final line feed. Integers are written exactly, also beyond the range a double holds without loss. It is the text that `stav eval --canonical` prints, without the line feed the command ends it with. A `none` is `null`, a variant without payload is its name and a variant with payload is an object with that one entry. A `Bytes` value fits `Data`, so passing it to `toJson` type checks. If the argument contains bytes, evaluation stops with [E0620](/reference/error-codes#e0620) and reports the path to the bytes, including nested fields, keys and list positions.

### Reading data

`fromData` gives the content of a [`Data`](/reference/types#data) value a type. It follows the rules of `parseJson` for the document that `toJson` would write, without writing the text: the expected type fixes `T`, structs and maps read by their keys, a missing field takes its default, and a value that does not fit gives `err` with its path. Two things differ, because the value never becomes text:

- A `Path` and a byte sequence keep their types.
- A `Float` without a fraction stays a `Float`, so it does not read as an `Int`.

A hidden field is no part of the output, so it is not read. It takes its default. The parts of the value and the bytes of its texts count toward the [limits](/reference/totality#limits).

Data often says itself what it is. Read the part that is always there first, with the rest left as `Data`, and read that when its type is known:

<!-- file: events.stav -->

```stav
struct Event { kind: Str, detail: Data }
struct Resize { width: Int, height: Int }

fn area(event: Data) -> Result<Int, Str> =
  let known: Event = try fromData(event)
  in if known.kind == "resize" {
    let size: Resize = try fromData(known.detail) in ok(size.width * size.height)
  } else {
    err("no size in `#{known.kind}`")
  }

struct Root {
  resize: Result<Int, Str> = area({ kind = "resize", detail = { width = 80, height = 24 } })
  close:  Result<Int, Str> = area({ kind = "close", detail = none })
  wrong:  Result<Int, Str> = area({ kind = "resize", detail = { width = "80", height = 24 } })
}
```

<!-- run: eval -o yaml events.stav -->

```yaml
resize:
  ok:
    value: 1920
close:
  err:
    error: "no size in `close`"
wrong:
  err:
    error: "at `width`, expected `Int`, found a `Str`"
```

## Strings

| Signature | Description |
|---|---|
| `len(b: Bytes) -> Int` | The number of bytes. |
| `len(s: Str) -> Int` | The number of Unicode scalar values. Also counts the elements of a list, set or map. |
| `nonEmpty(s: Str) -> Bool` | Whether `len(s)` is at least 1. Also takes a list, set or map. |
| `join(xs: List<Str>, sep: Str) -> Str` | The elements of `xs` with `sep` between them. |
| `split(s: Str, sep: Str where nonEmpty) -> List<Str>` | The pieces of `s` between occurrences of `sep`, empty pieces included. |
| `replace(s: Str, from: Str where nonEmpty, to: Str) -> Str` | `s` with every occurrence of `from` replaced by `to`. |
| `trim(s: Str) -> Str` | `s` without ASCII whitespace at either end. |
| `trimEnd(s: Str) -> Str` | `s` without ASCII whitespace at the end only. |
| `lower(s: Str) -> Str` | `s` with ASCII letters in lowercase. Other characters are kept. |
| `upper(s: Str) -> Str` | `s` with ASCII letters in uppercase. Other characters are kept. |
| `startsWith(s: Str, prefix: Str) -> Bool` | Whether `s` starts with `prefix`. |
| `endsWith(s: Str, suffix: Str) -> Bool` | Whether `s` ends with `suffix`. |
| `contains(s: Str, needle: Str) -> Bool` | Whether `needle` occurs in `s`. Also tests membership in a list or a set. |
| `matches(s: Str, pattern: Str) -> Bool` | Whether the regular expression `pattern` matches the whole of `s`. |
| `captures(s: Str, pattern: Str) -> Option<List<Str>>` | The capture groups of a whole-string match of `pattern` in `s`, or `none` when there is no match. |
| `lines(s: Str) -> List<Str>` | The lines of `s`, split at each LF. A final empty line is dropped. |
| `indent(s: Str, n: Int where 0..=64) -> Str` | `s` with `n` spaces before every line that is not empty. |

An empty `sep` for `split`, an empty `from` for `replace` and an `n` outside `0..=64` for `indent` stop evaluation with [`E0803`](/reference/error-codes#e0803), like any other argument that violates the refinement of its parameter:

<!-- file: split.stav -->

```stav
struct Root { parts: List<Str> = [] }

let sep = ""

parts = split("a,b", sep)
```

<!-- run: eval split.stav -->

```text
error[E0803]: value violates a refinement
  ┌─ split.stav:5:22
  │
5 │ parts = split("a,b", sep)
  │                      ^^^
  │                      │
  │                      the string is empty
  │
  = help: the argument `sep` of `split` must not be empty
```

`matches` tests the whole string, as if the pattern were anchored at both ends, so `matches("abc", r"b")` is `false`. Write `r".*b.*"` to search anywhere. Patterns use a syntax with linear time matching: no backreferences and no lookaround. The size of a pattern has [limits](/reference/totality#regular-expressions), and its size and the length of the string decide what a match costs. A pattern written as a literal is checked before evaluation and an invalid one is [`E0415`](/reference/error-codes#e0415). A pattern computed during evaluation is checked when it is used, and an invalid one is [`E0609`](/reference/error-codes#e0609). The same rules hold for the pattern of `captures`:

<!-- file: regex.stav -->

```stav
struct Root { ok: Bool = false }

let pattern = "[a-z"

ok = matches("abc", pattern)
```

<!-- run: eval regex.stav -->

```text
error[E0609]: `[a-z` is not a valid regular expression
  ┌─ regex.stav:5:21
  │
5 │ ok = matches("abc", pattern)
  │                     ^^^^^^^
```

`nonEmpty` and `matches` also work as refinement predicates in a type, as in `Str where nonEmpty` and `Str where matches(r"[a-z]+")`. See [types](/reference/types).

`captures` matches the whole string too, and returns the groups of the match, without the group of the whole pattern. A group that took no part in the match is `""`. A pattern without groups that matches gives `[]`, and a pattern that does not match gives `none`:

<!-- file: captures.stav -->

```stav
struct Root { date: List<Str> = [], rest: List<Str> = [] }

let version = "1.24"

date = captures("2026-11-30", r"(\d+)-(\d+)-(\d+)") ?? []
rest = captures(version, r"\d+\.(\d+)\.?(\d+)?") ?? []
```

<!-- run: eval -o toml captures.stav -->

```toml
date = ["2026", "11", "30"]
rest = ["24", ""]
```

<!-- file: strings.stav -->

```stav
struct Root { results: Map<Str, Data> = {} }

results {
  len        = len("h\u{e9}llo")
  join       = join(["a", "b", "c"], "-")
  split      = split("a,b,,c", ",")
  replace    = replace("a.b.c", ".", "::")
  trim       = trim("  padded\t")
  trimEnd    = trimEnd("  a \n")
  lower      = lower("MiXed")
  upper      = upper("MiXed")
  startsWith = startsWith("prefix", "pre")
  endsWith   = endsWith("suffix", "fix")
  contains   = contains("haystack", "st")
  matches    = [matches("abc123", r"[a-z]+\d+"), matches("abc", r"b")]
  lines      = lines("x\ny\n")
  indent     = indent("one\n\ntwo\n", 2)
  nonEmpty   = [nonEmpty(""), nonEmpty("x")]
}
```

<!-- run: eval -o toml strings.stav -->

```toml
[results]
contains = true
endsWith = true
indent = "  one\n\n  two\n"
join = "a-b-c"
len = 5
lines = ["x", "y"]
lower = "mixed"
matches = [true, false]
nonEmpty = [false, true]
replace = "a::b::c"
split = ["a", "b", "", "c"]
startsWith = true
trim = "padded"
trimEnd = "  a"
upper = "MIXED"
```

## Lists and sets

| Signature | Description |
|---|---|
| `map<A, B>(xs: List<A>, f: Fn(A) -> B) -> List<B>` | `f` applied to every element, in order. |
| `filter<A>(xs: List<A>, f: Fn(A) -> Bool) -> List<A>` | The elements for which `f` returns `true`, in order. |
| `fold<A, B>(xs: List<A>, init: B, f: Fn(B, A) -> B) -> B` | A left fold: `f` is called once per element, with the result so far and the element. |
| `flatten<A>(xss: List<List<A>>) -> List<A>` | The inner lists concatenated. |
| `sort<A>(xs: List<A>) -> List<A>` | The elements in ascending order. The sort is stable. |
| `sortBy<A, K>(xs: List<A>, key: Fn(A) -> K) -> List<A>` | The elements in ascending order of `key`, which is called once per element. The sort is stable. |
| `unique<A>(xs: List<A>) -> List<A>` | The first occurrence of every element, in order. |
| `reverse<A>(xs: List<A>) -> List<A>` | The elements in reverse order. |
| `range(start: Int, end: Int) -> List<Int>` | The integers from `start` up to `end`, without `end`. Empty when `end <= start`. |
| `any<A>(xs: List<A>, f: Fn(A) -> Bool) -> Bool` | Whether `f` returns `true` for some element. Stops at the first one. |
| `all<A>(xs: List<A>, f: Fn(A) -> Bool) -> Bool` | Whether `f` returns `true` for every element. Stops at the first `false`. |
| `first<A>(xs: List<A>) -> Option<A>` | The first element, or `none` for an empty list. |
| `last<A>(xs: List<A>) -> Option<A>` | The last element, or `none` for an empty list. |
| `get<A>(xs: List<A>, i: Int) -> Option<A>` | The element at index `i`, counting from 0, or `none` when there is none. Also looks up a key in a map. |
| `len<A>(xs: List<A>) -> Int` | The number of elements. Also takes a set or a map. |
| `contains<A>(xs: List<A>, x: A) -> Bool` | Whether `x` is an element. Also takes a set. |
| `toList<A>(s: Set<A>) -> List<A>` | The elements of the set in canonical order. |
| `toSet<A>(xs: List<A>) -> Set<A>` | The elements as a set, without duplicates. |

The higher order builtins `map`, `filter`, `fold`, `any`, `all` and `sortBy` take lists, and `filterMap` and `mapValues` take maps. Turn a set into a list with `toList` first. The function argument is usually a lambda, whose parameters take their types from the builtin and need no annotation: `fn(x) = x * 2`.

`sort` needs elements that can be ordered: `Int`, `Float`, `Str` (compared byte by byte) or a sum type without payloads (in declaration order). `sortBy` needs the same of the keys its function returns, so it sorts a list of structs by one of their fields, or by anything else derived from an element:

<!-- file: sortby.stav -->

```stav
struct Item { name: Str, price: Int }
struct Root { cheap: List<Str> = [], steepest: Int = 0 }

let items = [Item { name = "pen", price = 3 }, Item { name = "ink", price = 8 }, Item { name = "pad", price = 3 }]

cheap    = sortBy(items, fn(x) = x.price).map(fn(x) = x.name)
steepest = items.sortBy(fn(x) = 0 - x.price)[0].price
```

<!-- run: eval -o toml sortby.stav -->

```toml
cheap = ["pen", "pad", "ink"]
steepest = 8
```

Elements with equal keys keep their order, as `pen` and `pad` do. `unique` and `toSet` need a key type: `Bool`, `Int`, `Str`, `Path`, a sum type without payloads, a symbol type or `Ref<T>`. Anything else is [`E0401`](/reference/error-codes#e0401).

The first argument of a builtin has no expected type, so a list of variants needs a qualified first element, as in `sort([Level.warn, debug])`.

<!-- file: lists.stav -->

```stav
struct Root { results: Map<Str, Data> = {} }

let xs = [3, 1, 4, 1, 5]
let empty: List<Int> = []
let total = fold(xs, 0, fn(acc: Int, x: Int) = acc + x)

results {
  map      = map(xs, fn(x: Int) = x * 10)
  filter   = filter(xs, fn(x: Int) = x % 2 == 1)
  fold     = total
  flatten  = flatten([[1], [], [2, 3]])
  sort     = sort(xs)
  unique   = unique(xs)
  reverse  = reverse(xs)
  range    = [range(2, 5), range(5, 2)]
  any      = any(xs, fn(x: Int) = x > 4)
  all      = all(xs, fn(x: Int) = x > 4)
  first    = first(xs) ?? -1
  last     = last(empty) ?? -1
  get      = [get(xs, 2) ?? -1, get(xs, 9) ?? -1]
  len      = len(xs)
  contains = contains(xs, 4)
  toSet    = toSet(["b", "a", "b"])
  toList   = toList(toSet(["b", "a"]))
}
```

<!-- run: eval -o toml lists.stav -->

```toml
[results]
all = false
any = true
contains = true
filter = [3, 1, 1, 5]
first = 3
flatten = [1, 2, 3]
fold = 14
get = [4, -1]
last = -1
len = 5
map = [30, 10, 40, 10, 50]
range = [[2, 3, 4], []]
reverse = [5, 1, 4, 1, 3]
sort = [1, 1, 3, 4, 5]
toList = ["a", "b"]
toSet = ["a", "b"]
unique = [3, 1, 4, 5]
```

## Maps

| Signature | Description |
|---|---|
| `keys<K, V>(m: Map<K, V>) -> List<K>` | The keys in canonical order. |
| `values<K, V>(m: Map<K, V>) -> List<V>` | The values in the order of their keys. |
| `hasKey<K, V>(m: Map<K, V>, k: K) -> Bool` | Whether `m` has the key `k`. |
| `get<K, V>(m: Map<K, V>, k: K) -> Option<V>` | The value of `k`, or `none` when `m` has no such key. |
| `mapValues<K, V, W>(m: Map<K, V>, f: Fn(K, V) -> W) -> Map<K, W>` | The same keys, each with `f` applied to the key and its value. |
| `filterMap<K, V>(m: Map<K, V>, f: Fn(K, V) -> Bool) -> Map<K, V>` | The entries for which `f` returns `true`. |
| `union<K, V>(a: Map<K, V>, b: Map<K, V>) -> Map<K, V>` | Every entry of `a` and `b`. Where both have a key, the value of `b` wins. |

The canonical order of `Str` keys is byte order, and keys of a sum type follow the declaration order of its variants.

`union` is shallow and simple: it never looks inside the values and knows nothing of priorities. It is not the merge that combines contributions, which [merging rules](/reference/merging) describes.

<!-- file: maps.stav -->

```stav
struct Root { results: Map<Str, Data> = {} }

let m = { b = 2, a = 1, c = 3 }

results {
  keys      = keys(m)
  values    = values(m)
  hasKey    = [hasKey(m, "a"), hasKey(m, "z")]
  get       = get(m, "c") ?? 0
  len       = len(m)
  mapValues = mapValues(m, fn(k: Str, v: Int) = "#{k}=#{v}")
  filterMap = filterMap(m, fn(k: Str, v: Int) = v > 1)
  union     = union(m, { a = 10, d = 4 })
}
```

<!-- run: eval -o toml maps.stav -->

```toml
[results]
get = 3
hasKey = [true, false]
keys = ["a", "b", "c"]
len = 3
values = [1, 2, 3]

[results.filterMap]
b = 2
c = 3

[results.mapValues]
a = "a=1"
b = "b=2"
c = "c=3"

[results.union]
a = 10
b = 2
c = 3
d = 4
```

## Numbers

| Signature | Description |
|---|---|
| `min(a: Int, b: Int) -> Int` | The smaller of `a` and `b`. Also takes two `Float` values. |
| `max(a: Int, b: Int) -> Int` | The larger of `a` and `b`. Also takes two `Float` values. |
| `abs(x: Int) -> Int` | The absolute value of `x`. |

`min` and `max` take two numbers of the same type. The smallest `Int`, `-9223372036854775808`, has no positive counterpart, so `abs` of it is [`E0601`](/reference/error-codes#e0601). Arithmetic itself is described in [expressions and statements](/reference/expressions).

<!-- file: numbers.stav -->

```stav
struct Root { results: Map<Str, Data> = {} }

results {
  min = [min(3, 8), min(-1, 1)]
  max = [max(3, 8), max(1.5, 0.5)]
  abs = [abs(-4), abs(4)]
}
```

<!-- run: eval -o toml numbers.stav -->

```toml
[results]
abs = [4, 4]
max = [8, 1.5]
min = [3, -1]
```
