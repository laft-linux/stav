# Types

Every Stav expression has a type, and the whole program is type checked before any of it is evaluated. This page lists the built-in types, the types a program declares, and the rules that decide which values fit where.

## Built-in types

| Type | Values | Notes |
|---|---|---|
| `Bool` | `true` and `false` | |
| `Int` | signed 64-bit integers | overflow is [E0601](/reference/error-codes#e0601) |
| `Float` | finite binary64 numbers | a result that is not finite is [E0602](/reference/error-codes#e0602) |
| `Str` | UTF-8 strings | |
| `Bytes` | finite sequences of arbitrary bytes | see [byte literals](/reference/lexical-structure#byte-literals) |
| `Path` | paths inside an import root | see the spelling in source and output under [path literals](/reference/lexical-structure#path-literals) |
| `Data` | any data value | see [`Data`](#data) |
| `List<T>` | ordered sequences | |
| `Set<T>` | sets in a canonical order | `T` must be a [key type](#key-types) |
| `Map<K, V>` | maps in a canonical key order | `K` must be `Str` or a sum type without payloads |
| `Option<T>` | `none` or a value of `T` | see [options](#options) |
| `Ref<T>` | a reference to a labeled block of the struct `T` | see [references](#references) |
| `Part<S>` | a fragment of a body of the struct `S` | see [parts](/guide/structuring) |
| `Fn(A, B) -> R` | functions | see [function types](#function-types) |
| `FnName<F>` | the name of a top-level function of type `F` | see [function names](#function-names) |
| `Result<T, E>` | `ok(value: T)` or `err(error: E)` | see [results and errors](#results-and-errors) |

Every `struct` and `type` declared in scope is a type as well, and so is every [symbol type](#symbol-types) the host program registers.

## Nominal typing

Structs and sum types are nominal. Two declarations with the same fields or the same variants are still different types, and a value of one never fits the other.

<!-- file: nominal.stav -->

```stav
struct A { x: Int = 0 }

struct B { x: Int = 0 }

struct Root { a: A = {} }

a = B { x = 1 }
```

<!-- run: check nominal.stav -->

```text
error[E0401]: expected `A`, found `B`
  ┌─ nominal.stav:7:5
  │
7 │ a = B { x = 1 }
  │     ^^^^^^^^^^^
```

A type is identified by the file that declares it and its name, so a type imported from a module never unifies with a local type of the same name. Functions and types that a program declares may take type parameters, as [generics](#generics) describes.

## Key types

A key type can be a `Set` element. Key types are `Bool`, `Int`, `Str`, `Path`, sum types whose variants have no payload, symbol types and `Ref<T>`. `Float`, `Bytes`, collections, structs and sum types with payloads are not key types.

Map keys are stricter. A map key is `Str` or a sum type whose variants have no payload. Anything else is [E0411](/reference/error-codes#e0411):

<!-- file: keys.stav -->

```stav
struct Point { x: Float, y: Float }

struct Root {
  points: Set<Point> = []
  ports:  Map<Int, Str> = {}
}
```

<!-- run: check keys.stav -->

```text
error[E0411]: `Point` cannot be a set element
  ┌─ keys.stav:4:15
  │
4 │   points: Set<Point> = []
  │               ^^^^^
  │
  = help: set elements are `Bool`, `Int`, `Str`, `Path`, sum types without fields, symbol types or `Ref<T>`

error[E0411]: `Int` cannot be a map key
  ┌─ keys.stav:5:15
  │
5 │   ports:  Map<Int, Str> = {}
  │               ^^^
  │
  = help: map keys are `Str` or a sum type whose variants have no fields
```

## Structs

A struct declares named fields. Each field has a type and may have a default value and a [`block` clause](/reference/expressions#blocks). A record update copies a struct and replaces fields, as [expressions](/reference/expressions#record-update) describes.

<!-- file: structs.stav -->

```stav
## A web upstream.
struct Upstream {
  ## The base URL.
  url:    Str where matches(r"https?://.*")
  weight: Int where 1..=100 = 10
  tags:   Set<Str> = []
  backup: Option<Str>
}

struct Root { upstreams: Map<Str, Upstream> = {} block upstream }

upstream primary { url = "https://a.example.org" }
upstream backup {
  url    = "https://b.example.org"
  weight = 5
  backup = "https://c.example.org"
}
```

<!-- run: eval structs.stav -->

```json
{
  "upstreams": {
    "backup": {
      "url": "https://b.example.org",
      "weight": 5,
      "tags": [],
      "backup": "https://c.example.org"
    },
    "primary": {
      "url": "https://a.example.org",
      "weight": 10,
      "tags": [],
      "backup": null
    }
  }
}
```

- A field without a default whose type is not an `Option` is required. A required field that is still missing in the final value is [E0801](/reference/error-codes#e0801).
- A field of type `Option<T>` without a default defaults to `none`.
- A default is an expression evaluated in the scope of the file that declares the struct. It may read other fields through [`self`](/guide/self). A default has the lowest [priority](/reference/merging). It is evaluated only when it may fill a field, decided statically from contributions before any deferred value runs, and at most once per field it fills. A default that loses at its own path never runs, even without `self`. Whole defaults of structs, sums with payload variants, options, maps and `Data` run unless higher contributions cover their paths. A higher tagged-block selection does not cover a payload sum, so even a default that constructs another variant may run and fail. [Declared defaults](/reference/merging#declared-defaults) describes coverage and shows both matching and discarded variants.
- A field cannot hold a function or a part, at any depth ([E0412](/reference/error-codes#e0412)). Functions and parts are not data.
- Under the `config` profile a type cannot contain itself, directly or through `List`, `Set`, `Map`, `Option` or a variant payload ([E0410](/reference/error-codes#e0410)), so every value is a finite tree. Under `script` a recursive struct or sum type is allowed when it has a value that holds no value of itself, and a field of a recursive type may default only to `none`, `[]` or `{}`. To point at another value, use a [reference](#references).

<!-- file: recursive.stav -->

```stav
struct Node { children: List<Node> = [] }

struct Root { tree: Node = {} }
```

<!-- run: check recursive.stav -->

```text
error[E0410]: `Node` contains itself
  ┌─ recursive.stav:1:15
  │
1 │ struct Node { children: List<Node> = [] }
  │               ^^^^^^^^
  │
  = note: cycle: Node -> Node
  = note: the `script` profile allows a recursive type that stops at a value
  = help: values must be finite trees, so refer to other values by label with `Ref<T>`
```

### Checks

A struct can declare rules that relate its fields. A `check c : m` clause reads the fields through `self` as a [default](#structs) does, and `c` has type `Bool`. Every check runs on each complete value of the struct: the merged instance of a block or of a map entry, and each struct literal that an expression builds.

<!-- file: checks.stav -->

```stav
struct Service {
  kind: Str = "longrun"
  exec: Option<List<Str>>
  check self.kind != "longrun" || self.exec != none : "a longrun needs `exec`"
}
struct Root { services: Map<Str, Service> = {} block service }

service web { exec = ["nginx"] }
service ssh { kind = "oneshot" }
```

<!-- run: eval checks.stav -->

```json
{
  "services": {
    "ssh": {
      "kind": "oneshot",
      "exec": null
    },
    "web": {
      "kind": "longrun",
      "exec": [
        "nginx"
      ]
    }
  }
}
```

A value that does not pass is [E0806](/reference/error-codes#e0806), with the message `m`:

<!-- file: checks-fail.stav -->

```stav
struct Service {
  kind: Str = "longrun"
  exec: Option<List<Str>>
  check self.kind != "longrun" || self.exec != none : "a longrun needs `exec`"
}
struct Root { services: Map<Str, Service> = {} block service }

service web { exec = ["nginx"] }
service db { }
```

<!-- run: eval checks-fail.stav -->

```text
error[E0806]: a check of `Service` fails
  ┌─ checks-fail.stav:9:1
  │
4 │   check self.kind != "longrun" || self.exec != none : "a longrun needs `exec`"
  │   ---------------------------------------------------------------------------- check declared here
  ·
9 │ service db { }
  │ ^^^^^^^^^^^^^^
  │ │
  │ a longrun needs `exec`
```

- `m` has type `Str` and is evaluated only when `c` does not hold. It may interpolate the fields, as in `"a longrun needs `exec`, not #{self.kind}"`.
- A check runs on every complete value of the struct: an instance of a block or of a map entry, and a value that an expression builds, such as a struct literal in a list or the result of a function.
- A check is checked as a default is: `self.f` names a field of the same struct, and `self` never searches outward.
- A struct with a missing required field has no value to check, so [E0801](/reference/error-codes#e0801) is reported and its checks do not run.
- `check` is a clause only at the start of a member of a struct body. A field may still be named `check`, and a variant may be called `check`.
- A rule that needs what the root does not hold, such as a package index, still belongs to the host.

### Keys and hidden fields

An evaluated struct stores each visible field under its declared name unless `as` supplies another key. It omits hidden fields.

<!-- file: keys.stav -->

```stav
## Headers of a request.
struct Headers {
  ## Read by `url`, and shown by no output.
  hidden base: Str = "https://example.org"
  content_type: Str as "Content-Type" = "text/plain"
  url: Str = "#{self.base}/index.html"
  check self.base != "" : "a base is needed"
}

struct Root { headers: Headers = Headers {} }
```

<!-- run: eval keys.stav -->

```json
{
  "headers": {
    "Content-Type": "text/plain",
    "url": "https://example.org/index.html"
  }
}
```

- A key is a string literal without interpolation ([E0309](/reference/error-codes#e0309)), because it must be known before anything is evaluated. It follows the type and precedes the default.
- Two fields that are not hidden cannot have the same key ([E0308](/reference/error-codes#e0308)). A field without `as` has its name as its key, and a hidden field has no key.
- `hidden` is a modifier only at the start of a field. A field may still be named `hidden`.
- A hidden field is an ordinary field for everything but the output: it is merged, defaulted, refined and checked, and `self`, the checks and the other defaults read it. It is in no value, so a path that names it is [E0805](/reference/error-codes#e0805). A field that your program reads is therefore not hidden.
- A path names a field by its name, whatever its key. `stav eval --path headers.content_type keys.stav` prints `"text/plain"`.
- JSON, TOML and YAML write the output key, quoting it like a map key. Stav source writes the declared field name. For example, TOML writes `Content-Type = "text/plain"`. A host reads the key too, so a Rust struct renames the field as it renames a map key, with `#[serde(rename = "Content-Type")]`.

## Sum types

A sum type lists its variants. A variant is either a bare name or a name with named payload fields. Payload fields are declared like function parameters, with optional defaults and refinements.

<!-- file: sums.stav -->

```stav
type Level = debug | info | warn | error

type Ready =
  | immediate
  | notify(fd: Int where 0..=1023)
  | check(cmd: List<Str>, interval: Int = 1)

struct Service {
  level: Level = info
  ready: Ready = immediate
}

struct Root { services: Map<Str, Service> = {} block service }

service a { ready = notify(3) }
service b { ready = check(cmd = ["probe"]) }
service c {
  level = Level.warn
  ready = Ready.notify(fd = 4)
}
service d { }
```

<!-- run: eval -o yaml sums.stav -->

```yaml
services:
  a:
    level: info
    ready:
      notify:
        fd: 3
  b:
    level: info
    ready:
      check:
        cmd:
          - probe
        interval: 1
  c:
    level: warn
    ready:
      notify:
        fd: 4
  d:
    level: info
    ready: immediate
```

- Variant names are unique within one sum type. Different sum types may reuse them.
- A variant must not be named after a built-in type, such as `Int` or `Str` ([E0301](/reference/error-codes#e0301)). Stav has no union types, so `type T = Int | Str` is refused. A sum with payloads, such as `| int(v: Int) | str(v: Str)`, holds one of several types.
- A variant without payload is written as a bare name, such as `info`, where a value of its sum type is expected.
- A variant with payload is constructed with call syntax. Arguments may be positional, in the order of the declaration, or named. Payload fields with defaults may be left out. The call eagerly builds a complete plain value, evaluating omitted defaults like function parameter defaults. Higher merge contributions can replace the resulting fields, but do not suppress any part of a participating call.
- The qualified forms `Level.info` and `Ready.notify(fd = 3)` work everywhere, and so does `alias.Ready.notify(fd = 3)` for a type imported as `alias`.
- JSON, TOML and YAML represent a variant without payload by its name and a variant with payload by a map from its name to its fields. `Checked::render_stav` writes the constructor name and includes named arguments for a payload, as in `notify(fd = 3)`. It qualifies the name when the bare constructor would resolve differently or produce a warning.

## Type aliases

A `type` declaration whose right side is a type, rather than a list of variants, declares an alias. An alias is another name for the type it names, so the two are the same type everywhere. It declares no new type, and two aliases of one type are the same type too.

<!-- file: aliases.stav -->

```stav
type Port = Int where 1..=65535

type Level = debug | info | warn

type Verbosity = Level

type Loader = limine

type Color = | Red

struct Root {
  listen: Port = 8080
  admin:  Port where 1024.. = 9000
  level:  Verbosity = Verbosity.warn
  loader: Loader = limine
  color:  Color = Red
}
```

<!-- run: eval aliases.stav -->

```json
{
  "listen": 8080,
  "admin": 9000,
  "level": "warn",
  "loader": "limine",
  "color": "Red"
}
```

- An alias can be written wherever a type name can: in field, parameter, return and `let` types, in type arguments, and as `alias.Name` from an import. An alias of a struct also writes struct values, as in `Cfg { a = 1 }`, and names the root struct, so `type Root = schema.Config` makes an imported struct the root. An alias of a sum type writes its variants, as in `Verbosity.warn`, in expressions and in patterns.
- A refinement in the aliased type belongs to the alias, and a use may add more. `Port where 1024..` must satisfy both `1..=65535` and `1024..`. The predicates of the alias are evaluated where the alias is declared.
- An alias cannot refer to itself, directly or through other aliases ([E0410](/reference/error-codes#e0410)). It may take type parameters, so `type Pairs<T> = List<Map<Str, T>>` is written `Pairs<Int>`.
- The right side is an alias when it is a type, and a sum otherwise. A bare lowercase name, as in `type Loader = limine`, is a sum with one variant, and `type T = A | B` is a sum of two variants. A bare type name, as in `type Color = Red`, is an alias, so a sum with one variant whose name could be a type is written with a leading `|`, as in `type Color = | Red`. When no type has that name, the error says so:

<!-- file: alias-sum.stav -->

```stav
type Color = Red

struct Root { color: Color }
```

<!-- run: check alias-sum.stav -->

```text
error[E0302]: unknown type `Red`
  ┌─ alias-sum.stav:1:14
  │
1 │ type Color = Red
  │              ^^^
  │
  = help: write `type Color = | Red` to declare a sum with one variant `Red`
```

## Options

`Option<T>` holds either `none` or a value of `T`. A value of `T` fits wherever an `Option<T>` is expected and is wrapped implicitly, so there is no constructor for the present case. An `Option` of an `Option` is [E0413](/reference/error-codes#e0413).

Reading an option uses `?.`, `??` or a [`match`](/reference/expressions#match):

<!-- file: options.stav -->

```stav
struct Tls {
  cert: Str = "/etc/tls/cert.pem"
  port: Int = 443
}

struct Root {
  tls:   Option<Tls>
  plain: Option<Tls>
  limit: Option<Int>
  port:  Int = 0
}

tls { port = 8443 }
limit = 5
port  = self.tls?.port ?? 80
```

<!-- run: eval options.stav -->

```json
{
  "tls": {
    "cert": "/etc/tls/cert.pem",
    "port": 8443
  },
  "plain": null,
  "limit": 5,
  "port": 8443
}
```

In TOML output an attribute that is `none` is left out, because TOML has no null value.

## Expected types and inference

Type checking is bidirectional. Where a position requires a type, that expected type is pushed into the expression: the right side of an attribute, function arguments, struct fields, map values, list elements and function results. Where nothing is expected, the type is inferred from the expression itself, as for a `let` without an annotation, the operands of operators and the value a `match` inspects.

- The parameters and the result of a `fn` declaration must be annotated. The result type of a lambda may be left out. The parameters of a lambda may be left without a type where a function type is expected, as an argument of a call, the value of an annotated `let` or an element of a list whose element type is a function type; each then takes the type at its position, with its refinement. Elsewhere they must be annotated.
- A `let` binding takes the type of its value unless it is annotated.
- A list literal has the type of its first element, and every other element is checked against it.
- A type that is inferred from several expressions has no [refinements](#refinements).
- `[]`, `{}` and `none` have no type of their own and need an expected type ([E0430](/reference/error-codes#e0430)). The expected type must be one the literal can be: `[]` a list, a set or `Data`, and `{}` a map, a struct or `Data`, or an `Option` of one of these. Anything else is [E0401](/reference/error-codes#e0401), as for `level: Level = {}`.
- A brace literal without a type name is a struct literal where a struct is expected and a map literal everywhere else. A bare name in it is not a field shortcut, because only a literal that names its struct has those.
- The branches of `if` and `match` must all have one type, the expected type when there is one, or else the type of the first branch.

<!-- file: inference.stav -->

```stav
struct Root { hosts: List<Str> = [] }

let empty = []
let typed: List<Str> = []

hosts = typed
```

<!-- run: check inference.stav -->

```text
error[E0430]: cannot infer the type of `[]`
  ┌─ inference.stav:3:13
  │
3 │ let empty = []
  │             ^^
  │
  = help: add an annotation: `let xs: List<Str> = []`
```

## Coercions

A value changes its type implicitly only where an expected type asks for it, and only in these ways:

| From | To | Rule |
|---|---|---|
| `T` | `Option<T>` | wrapped implicitly |
| a list literal | `Set<T>` | elements checked against `T`, duplicates removed |
| an integer literal | `Float` | literals only, never a computed `Int` |
| `T` | `T where p` | accepted, and the predicate is checked when the value is known |
| `T where p` | `T` | always |
| an identifier | a sum type | the variant of that name |
| an identifier or a symbol word | a symbol type | a symbol literal |
| an identifier or a string literal | `Ref<T>` | a reference to that label |
| a string literal | a symbol type | only when the host allows strings for that type |
| any data value | `Data` | see [`Data`](#data) |
| an identifier or `alias.name` naming a top-level function | `FnName<F>` | the function's name |

`Bytes`, `Str` and `List<Int>` are distinct types. Passing a `Str` where `Bytes` is expected or a `Bytes` where `Str` is expected is [E0401](/reference/error-codes#e0401). Converting between bytes and text requires [`encodeUtf8` or `decodeUtf8`](/reference/builtins#conversion).

There are no other implicit conversions. An `Int` never becomes a `Str`, and arithmetic never mixes `Int` and `Float` ([E0431](/reference/error-codes#e0431)). Use [`toFloat`, `toInt` and `toStr`](/reference/builtins) to convert explicitly.

<!-- file: coercions.stav -->

```stav
struct Root {
  ratio: Float = 0.0
  avg:   Float = 0.0
}

let n = 3

ratio = n
avg   = 1.5 * 2
```

<!-- run: check coercions.stav -->

```text
error[E0401]: expected `Float`, found `Int`
  ┌─ coercions.stav:8:9
  │
8 │ ratio = n
  │         ^
  │
  = help: convert it with `toFloat(...)`

error[E0431]: cannot mix `Int` and `Float` in arithmetic
  ┌─ coercions.stav:9:13
  │
9 │ avg   = 1.5 * 2
  │             ^
  │
  = help: convert the `Int` with `toFloat(...)`
```

## Name resolution

A bare identifier in an expression is resolved before the program runs, in this order:

1. A lexical binding: a `let`, a parameter, a `for` or comprehension variable, a pattern binding, a top-level `let` or `fn` of the file, an import alias or a declaration of the host's prelude. When the expected type is `FnName<F>` and the identifier, or an `alias.name`, names a top-level function, the result is the function's name, not a function value ([function names](#function-names)). When the expected type is a sum type, a symbol type or `Ref<T>`, a binding whose type cannot be accepted there is skipped, as described below.
2. A variant, when the expected type is a sum type that has a variant of that name. In call position, `name(...)` is the variant with payload of that name.
3. A symbol, when the expected type is a symbol type.
4. A reference, when the expected type is `Ref<T>`.
5. Otherwise the name is unknown ([E0302](/reference/error-codes#e0302)), and the diagnostic suggests the closest names in scope and the variants of the expected type.

Where a symbol type or `Ref<T>` is expected, the type of the binding decides. If the binding's type can be accepted there, the binding wins and nothing is reported: a `let` of type `Ref<Unit>` passed where a `Ref<Unit>` is expected is that `let`. If it cannot, the binding could not have been meant, so the identifier is a symbol or a reference of the expected type, and the checker reports [W0302](/reference/error-codes#w0302). A function, a part, a module alias or a value of another type therefore does not hide a symbol or a reference of the same name. A top-level `let` used before its declaration is never skipped, whatever its type, so the use is [E0305](/reference/error-codes#e0305). A name that is no real symbol or label is still caught: by the host's validation of symbols, or by [E0802](/reference/error-codes#e0802) for references.

<!-- file: past.stav -->

```stav
struct Unit { after: List<Ref<Unit>> = [] }

struct Root { units: Map<Str, Unit> = {} block unit }

fn database() -> Part<Root> = part {
  unit db {}
}

let primary: Ref<Unit> = "cache"

include database()

unit cache {}

unit api {
  after = [db, primary]
}
```

<!-- run: eval -o toml past.stav -->

```toml
[units.api]
after = ["db", "cache"]

[units.cache]
after = []

[units.db]
after = []
```

`db` is the reference to the block `db`. `primary` has the type `Ref<Unit>`, so it is the binding, and its value is the label `cache`.

Variants follow the same rule, and so does a function, a part or a module alias that has the name of a symbol or a reference, with the same warning. A binding of a type that fits wins, and because shadowing a variant is almost always a mistake, the checker warns about it with [W0302](/reference/error-codes#w0302):

<!-- file: shadow.stav -->

```stav
type Level = debug | info | warn

struct Root { level: Level = info }

let warn: Level = Level.info

level = warn
```

<!-- run: check shadow.stav -->

```text
warning[W0302]: `warn` refers to a binding, not to the variant of `Level`
  ┌─ shadow.stav:7:9
  │
7 │ level = warn
  │         ^^^^
  │
  = help: rename the binding, or write `Level.warn` for the variant
```

A binding whose type does not fit gives way, so the name is the variant and the value is `warn`. The warning then says so:

<!-- file: shadowed.stav -->

```stav
type Level = debug | info | warn

struct Root { level: Level = info, limit: Int }

let warn = 1

limit = warn
level = warn
```

<!-- run: check shadowed.stav -->

```text
warning[W0302]: `warn` is the variant of `Level`, not the binding of type `Int`
  ┌─ shadowed.stav:8:9
  │
8 │ level = warn
  │         ^^^^
  │
  = help: rename the binding, or give it a type that fits
```

## References

`Ref<T>` refers to a labeled block of the struct `T` elsewhere in the same root. A reference is written as an identifier or a string literal, and its value is the label.

- When the program is checked, Stav finds the target map of `T`: the one field of type `Map<Str, T>` with a `block` clause that can be reached from the root struct through struct fields. If there is no such field, or more than one, every use of `Ref<T>` is [E0414](/reference/error-codes#e0414).
- After merging, every reference is checked against the keys of the target map, and against any extra labels the host declares. A label that names no block is [E0802](/reference/error-codes#e0802).
- JSON, TOML and YAML write a reference as its label. `Checked::render_stav` refuses a reference type with [E0807](/reference/error-codes#e0807).

<!-- file: refs.stav -->

```stav
struct Unit {
  exec:  List<Str> where nonEmpty
  after: List<Ref<Unit>> = []
}

struct Root { units: Map<Str, Unit> = {} block unit }

unit db { exec = ["/usr/bin/db"] }
unit cache { exec = ["/usr/bin/cache"] }
unit api {
  exec  = ["/usr/bin/api"]
  after = [db, "cahce"]
}
```

<!-- run: eval refs.stav -->

```text
error[E0802]: `units.api.after` refers to `cahce`, which is not a declared `unit`
   ┌─ refs.stav:12:16
   │
12 │   after = [db, "cahce"]
   │                ^^^^^^^
   │
   = note: references to `Unit` name the blocks of `unit`
   = help: did you mean `cache`?
```

## Data

`Data` accepts values of any data type. It lets a schema accept arbitrary structured content, such as the settings of another program.

- Functions, parts and capabilities cannot be stored in `Data`. The [Stav source renderer](/guide/embedding#check-evaluate-read) supports plain values in a `Data` field and reports [E0807](/reference/error-codes#e0807) for unsupported shapes.
- Where `Data` is expected, literals are checked element by element against `Data`, so lists and maps may mix types. The identifier keys of such a map literal are strings.
- Both `none` and byte sequences fit `Data`. Bytes keep their contents, including invalid UTF-8. JSON, TOML and YAML output report an error if a `Data` value contains bytes at any depth.
- A `Data` value can be stored, merged, compared and rendered. It has no fields and no operators, and it cannot be matched. To work with its content, read it as a type with [`fromData`](/reference/builtins#reading-data).
- Two `Data` values merge by their shape: maps merge per key, lists concatenate and scalars follow priorities. The details are on the [merging](/reference/merging) page.

<!-- file: data.stav -->

```stav
struct Root { settings: Data = none }

settings = { port = 80, hosts = ["a", "b"], tls = { enabled = true, ciphers = none } }
```

<!-- run: eval -o toml data.stav -->

```toml
[settings]
hosts = ["a", "b"]
port = 80

[settings.tls]
enabled = true
```

## Function types

`Fn(A, B) -> R` is the type of a function that takes an `A` and a `B` and returns an `R`.

- A top-level `fn` used as a value has a function type without its parameter defaults. A call through a function value passes every argument, positionally.
- A lambda captures the bindings around it.
- [Builtins](/reference/builtins) are not values. Wrap one in a lambda to pass it on, as in `map(xs, fn(x: Int) = toStr(x))`.
- Function types cannot be rendered and cannot appear in struct fields, except as the argument of `FnName<F>`.
- A call through a function value checks the arguments and the result against the function type of the expression that is called, besides what the function itself declares. A builtin such as `map` holds the function that it calls to the type of its argument in the same way.
- Only the type of the called expression counts. A function that gets another function type, for example as an argument of a parameter `f: Fn(Int) -> Int`, is called with that type. A type that is inferred for several functions, such as the elements of a list literal, asks for nothing more than the functions declare.

<!-- file: functions.stav -->

```stav
struct Root { labels: List<Str> = [] }

fn label(n: Int, prefix: Str = "#") -> Str = "#{prefix}#{n}"

fn apply(f: Fn(Int, Str) -> Str, xs: List<Int>) -> List<Str> =
  map(xs, fn(x: Int) = f(x, "n"))

labels = apply(label, [1, 2]) ++ [label(3)]
```

<!-- run: eval functions.stav -->

```json
{
  "labels": [
    "n1",
    "n2",
    "#3"
  ]
}
```

In the next program `share` accepts any `Int`, but `perWorker` is declared to take a positive one, so the second call fails:

<!-- file: function_refinements.stav -->

```stav
struct Root { shares: List<Int> }

fn share(workers: Int) -> Int = if workers == 0 { 0 } else { 100 / workers }

let perWorker: Fn(Int where 1..) -> Int = share

shares = [perWorker(4), perWorker(0)]
```

<!-- run: eval function_refinements.stav -->

```text
error[E0803]: value violates a refinement
  ┌─ function_refinements.stav:7:35
  │
5 │ let perWorker: Fn(Int where 1..) -> Int = share
  │                   ------------- constraint declared here
6 │ 
7 │ shares = [perWorker(4), perWorker(0)]
  │                                   ^
  │                                   │
  │                                   0 is not in 1..
  │
  = note: the function is called as `Fn(Int where ...) -> Int`
```

## Function names

`FnName<F>` is the type of the name of a top-level function whose declared type is `F`, compared without [refinements](#refinements). A call checks the refinements that the function itself declares. Write the function name, bare or as `alias.name`, where an `FnName` is expected. The value can be stored in a field or in `Data` and compared. JSON, TOML and YAML write the function's address. `Checked::render_stav` refuses a schema containing `FnName` with [E0807](/reference/error-codes#e0807). Only a host program can resolve the address.

<!-- file: fn-names.stav -->

```stav
struct Root { next: FnName<Fn(Int) -> Bool> = positive }

fn positive(n: Int) -> Bool = n > 0
```

<!-- run: eval fn-names.stav -->

```json
{
  "next": "positive"
}
```

A module's function is written as `alias.name` through an import alias in scope, as in `rules.positive`. Its canonical address is the alias of the first entry file that reaches the module, so two aliases of one module name the same function. A function that no entry file reaches has no address, and a name that two functions share is ambiguous; both are [E0445](/reference/error-codes#e0445).

## Generics

A `struct`, a `type` or a `fn` declaration may take type parameters. A generic function infers them at the call site. A generic struct, sum or alias is written with its arguments, and a struct literal takes them from the expected type.

<!-- file: generics.stav -->

```stav
struct Box<T> { v: T }

fn unbox<T>(b: Box<T>) -> T = b.v

fn first<T>(xs: List<T>) -> Option<T> = if xs == [] { none } else { xs[0] }

struct Root {
  a: Int = unbox(Box { v = 1 })
  b: Option<Str> = first(["x"])
}
```

<!-- run: eval generics.stav -->

```json
{
  "a": 1,
  "b": "x"
}
```

- A type parameter ranges over data types. A type argument cannot hold a function, a part or a capability, except inside `FnName<F>`, and a field that instantiates a generic type with one is [E0412](/reference/error-codes#e0412).
- A generic body is checked once with its parameters abstract. A value of `T` can be bound, passed, returned, put in a collection, compared with `==` and coerced to `Data`. Reading a field of it, applying an operator or matching it is [E0401](/reference/error-codes#e0401), and using it as a set element or a map key is [E0411](/reference/error-codes#e0411).
- Instantiated types are checked. `struct N { b: Box<N> }` is [E0410](/reference/error-codes#e0410), and a generic declaration may refer to itself only with its own parameters in order.
- A handle from the call API cannot name a generic function, because the handle cannot fix its type arguments.

<!-- file: box-fn.stav -->

```stav
struct Box<T> { v: T }

struct Root { b: Box<Fn(Int) -> Int> }
```

<!-- run: check box-fn.stav -->

```text
error[E0412]: a type argument cannot be `Fn(Int) -> Int`
  ┌─ box-fn.stav:3:22
  │
3 │ struct Root { b: Box<Fn(Int) -> Int> }
  │                      ^^^^^^^^^^^^^^
  │
  = help: functions, parts and capabilities are not data
```

## Results and errors

`Result<T, E>` is the built-in sum type with the variants `ok(value: T)` and `err(error: E)`. A file that declares its own `Result` uses its own declaration, with warning [W0301](/reference/error-codes#w0301), and a sum type with its own `ok` or `err` variant keeps it, because variants resolve by the expected type.

`try e` unwraps an `ok` value or a present `Option`, and returns the `err` or `none` from the enclosing function. The enclosing function returns an `Option` for an `Option` operand, or a `Result` with the same error type for a `Result` operand. A lambda that uses `try` declares its return type, and a parameter default or a part body cannot return, so `try` belongs in the function around them.

<!-- file: results.stav -->

```stav
fn parse(s: Str) -> Result<Int, Str> = if s == "" { err("empty") } else { ok(len(s)) }

fn size(s: Str) -> Result<Int, Str> = ok((try parse(s)) + 1)

struct Root {
  a: Result<Int, Str> = size("abc")
  b: Result<Int, Str> = size("")
}
```

<!-- run: eval results.stav -->

```json
{
  "a": {
    "ok": {
      "value": 4
    }
  },
  "b": {
    "err": {
      "error": "empty"
    }
  }
}
```

`try f(x)?.name` applies to the whole postfix chain, so it is `try (f(x)?.name)`. Write `(try f(x)).name` to read the field of the unwrapped value.

### Fallbacks

`a ?? b` gives the value inside an `ok` or a present `Option`, and `b` for an `err` or `none`. The right side is evaluated only when it is needed, and it can be another `Option` or `Result` with a fallback of its own. The value of the `err` is dropped. Use `try` to pass it on, or [`match`](/reference/expressions#match) to read it.

[`parseJson`, `parseToml` and `fromData`](/reference/builtins#json-and-toml) on the left of `??` read the type that the whole expression is expected to have. Where nothing is expected, they read the type of the right side. A value that has this type and violates a refinement or a `check` clause is an error and has no fallback:

<!-- file: fallbacks.stav -->

```stav
struct Theme { name: Str = "light", size: Int = 12 }

let old = r#"{"name": "dark"}"#
let new = "size = "

struct Root {
  theme: Theme = parseToml(new) ?? parseJson(old) ?? {}
  sizes: Map<Str, Int> = parseJson("[]") ?? {}
  next:  Int = (parseJson("7") ?? 0) + 1
}
```

<!-- run: eval -o yaml fallbacks.stav -->

```yaml
theme:
  name: dark
  size: 12
sizes: {}
next: 8
```

## Refinements

`T where p1 && p2` narrows the values of `T` with one or more predicates.

| Predicate | Applies to | Meaning |
|---|---|---|
| `a..b`, `a..=b`, `a..`, `..b`, `..=b` | `Int`, `Float` | a range, where `..` excludes the end and `..=` includes it |
| the same ranges | `Str`, `List`, `Set`, `Map` | a range on the length |
| `nonEmpty` | `Str`, `List`, `Set`, `Map` | the length is at least 1 |
| `matches(r"...")` | `Str` | the regular expression matches the whole string |
| `f` or `f(args)` | any type `T` | a function in scope of type `Fn(T) -> Bool`, or `Fn(T, ...) -> Bool` with the other arguments given |

- `matches` always matches the whole string, as if the pattern were anchored at both ends. Regular expressions run in linear time. An invalid pattern is [E0415](/reference/error-codes#e0415) when the program is checked.
- Refinements are checked on the final, merged values of struct fields, on function arguments when the function is called, on the arguments and the result of a call through a function value whose type has refinements, on variant payloads when the variant is constructed, and on `let` values with an annotated refined type.
- A refinement inside a collection type holds for every element of a list or a set, and for every key and every value of a map. A `Map<Str where nonEmpty, Int>` therefore has no entry with an empty key.
- A type argument may have a refinement too. Where a `Result<Int, Str>` is used as a `Result<Int where 1.., Str>`, the number inside it is checked.
- A refinement belongs to the place where it is written. A type that nobody wrote has none where it is the common type of several expressions, or where a call infers it for a type parameter. That holds for the branches of `if` and `match`, both sides of `??` and `++`, the elements of a list literal, the values of a map literal, the maps of `union` and the start of `fold`, in whatever order they are written. In `==` and `contains`, a literal is not checked against the refinements of the value it is compared with. A refinement in the declaration of a struct or a sum type always holds, and the value is checked wherever a written type asks for the refinement.
- A function that is a predicate checks the value and the other arguments against the refinements of its parameters, as in any other call.
- A failed check is [E0803](/reference/error-codes#e0803). It shows where the refinement is declared and what is wrong with the value.

<!-- file: refinements.stav -->

```stav
fn even(n: Int) -> Bool = n % 2 == 0

fn multiple(n: Int, of: Int) -> Bool = n % of == 0

struct Root {
  id:    Str where matches(r"[a-z]+")
  short: Str where 1..=8
  slots: Int where even && multiple(3) = 6
  ratio: Float where 0.0..1.0 = 0.5
  tags:  List<Str> where ..=3 = []
}

id    = "abc1"
short = ""
slots = 4
ratio = 1
tags  = ["a", "b"]
```

<!-- run: eval refinements.stav -->

```text
error[E0803]: value violates a refinement
   ┌─ refinements.stav:13:9
   │
 6 │   id:    Str where matches(r"[a-z]+")
   │          ---------------------------- constraint declared here
   ·
13 │ id    = "abc1"
   │         ^^^^^^
   │         │
   │         "abc1" does not match `[a-z]+`

error[E0803]: value violates a refinement
   ┌─ refinements.stav:14:9
   │
 7 │   short: Str where 1..=8
   │          --------------- constraint declared here
   ·
14 │ short = ""
   │         ^^
   │         │
   │         the length 0 is not in 1..=8

error[E0803]: value violates a refinement
   ┌─ refinements.stav:15:9
   │
 8 │   slots: Int where even && multiple(3) = 6
   │          ----------------------------- constraint declared here
   ·
15 │ slots = 4
   │         ^
   │         │
   │         `multiple` is false for 4

error[E0803]: value violates a refinement
   ┌─ refinements.stav:16:9
   │
 9 │   ratio: Float where 0.0..1.0 = 0.5
   │          -------------------- constraint declared here
   ·
16 │ ratio = 1
   │         ^
   │         │
   │         1.0 is not in 0.0..1.0
```

In the next program nobody wrote a type for `rules`, so its elements may have any port, although `web` is a `Rule<Port>`. The annotation of `checked` asks for ports again:

<!-- file: inferred_refinements.stav -->

```stav
type Port = Int where 1..=65535

struct Rule<P> {
  port: P
  note: Str = ""
}

struct Root {
  ports: List<Int>
}

let web: Rule<Port> = { port = 443 }
let rules = [web, { port = 0, note = "any port" }]

ports = [for rule in rules -> rule.port]
```

<!-- run: eval inferred_refinements.stav -->

```json
{
  "ports": [
    443,
    0
  ]
}
```

<!-- file: checked_rules.stav -->

```stav
type Port = Int where 1..=65535

struct Rule<P> {
  port: P
  note: Str = ""
}

struct Root {
  ports: List<Int>
}

let web: Rule<Port> = { port = 443 }
let rules = [web, { port = 0, note = "any port" }]
let checked: List<Rule<Port>> = rules

ports = [for rule in checked -> rule.port]
```

<!-- run: eval checked_rules.stav -->

```text
error[E0803]: value violates a refinement
   ┌─ checked_rules.stav:14:33
   │
 1 │ type Port = Int where 1..=65535
   │             ------------------- constraint declared here
   ·
14 │ let checked: List<Rule<Port>> = rules
   │                                 ^^^^^
   │                                 │
   │                                 0 is not in 1..=65535
```

## Symbol types

A host program that embeds Stav can register symbol types: domain values, such as package references, that Stav carries without understanding them. A symbol type has a name, a constructor builtin that converts a `Str`, and a check that the host runs on every literal. Where a symbol type is expected, an identifier is a literal of it, unless a binding of that name has a type that can be accepted there ([name resolution](#name-resolution)). Symbol words such as `name@1.2:static` and string literals are literals of it when the host allows them.

A symbol value is its type and its canonical text. Interpolation and JSON, TOML and YAML output use that text. Where the schema expects the registered symbol type, `Checked::render_stav` writes the canonical text as a bare word if the host allows words and the text forms a valid word. Otherwise it uses a quoted string if the host allows strings, or calls the registered constructor with the quoted text. A bare word that resolves to a prelude binding must evaluate to the supplied symbol. Stav does not check that a symbol names anything real. The host receives every symbol of the final value, with the place that wrote it and the path of the value that holds it, and validates them itself.

The `stav` command registers no symbol types. See [Embedding in Rust](/guide/embedding) for how a host declares them.
