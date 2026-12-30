# The `stav` command

The `stav` command formats, type checks and evaluates Stav programs, explains where the value of an attribute comes from, and serves editors as a language server. It is the `stav-cli` package on crates.io, and [installation](/guide/installation) shows how to install it.

```sh
stav init [DIR]
stav import [--from <FORMAT>] [--root <STRUCT>] <FILE>
stav fmt [--check] [--max-source-size <SIZE>] <PATH>...
stav check [OPTIONS] <ENTRY>
stav eval [OPTIONS] <ENTRY>
stav call [OPTIONS] <ENTRY> <FUNCTION>
stav why [OPTIONS] <ENTRY> <PATH>
stav fix [OPTIONS] <ENTRY> --edition <N>
stav repl [OPTIONS]
stav explain <CODE>
stav fetch [OPTIONS] [DIR]
stav lsp [OPTIONS]
```

`stav help <COMMAND>` and `stav <COMMAND> --help` describe every option, and `stav --version` prints the version and the commit it was built from.

## Options for every command

| Option | Meaning |
|---|---|
| `--message-format human` | Writes diagnostics as source excerpts with the spans underlined. This is the default. |
| `--message-format json` | Writes each diagnostic as one JSON object on its own line, for programs to read. |
| `--color auto` | Colors diagnostics when standard error is a terminal and `NO_COLOR` is unset or empty, except on a `dumb` terminal. This is the default. |
| `--color always` | Always colors diagnostics, even when `NO_COLOR` is set. |
| `--color never` | Never colors diagnostics. |
| `--max-errors <N>` | Shows the first `N` errors of the human format, 20 by default. `0` shows all of them. |

Diagnostics always go to standard error, and values and file lists to standard output. [Diagnostics](/reference/diagnostics) describes both formats.

## `stav init`

`stav init [DIR]` writes a first program as `app.stav` into the directory, the current one by default, and creates the directory when it does not exist. The program shows a struct, refinements, a sum type, a function and blocks. The command prints how to evaluate it:

<!-- run: init demo -->

```text
wrote `demo/app.stav`, which this command evaluates:

  stav eval demo/app.stav
```

<!-- run: eval -o toml --path upstreams.dev demo/app.stav -->

```toml
url = "http://127.0.0.1:9000"
weight = 10
```

When anything has the name `app.stav` already, a link to a missing file included, the command changes nothing and exits with status 2.

## `stav import`

`stav import <FILE>` prints a program that holds the data of a JSON, TOML or YAML document, with types that it infers. The program is a starting point, which you then correct and refine, as [Moving a configuration](/guide/moving-configuration) shows. Given this document:

<!-- file: app.json -->

```json
{
  "port": 8080,
  "Log Level": "warn",
  "servers": {
    "web": { "host": "10.0.0.1", "weight": 90 },
    "db": { "host": "10.0.0.2", "weight": null }
  },
  "limits": [1, 0.5]
}
```

the command prints:

<!-- run: import app.json -->

```stav
struct Root {
  port:      Int
  log_level: Str as "Log Level"
  servers:   Map<Str, Server> block server
  limits:    List<Float>
}

struct Server {
  host:   Str
  weight: Option<Int>
}

port      = 8080
log_level = "warn"

server web { host = "10.0.0.1", weight = 90 }
server db { host = "10.0.0.2", weight = none }

limits = [1, 0.5]
```

The program goes to standard output, laid out as `stav fmt` lays it out, and no file is written. The extension `.json`, `.toml`, `.yaml` or `.yml` names the format, and `--from json`, `--from toml` or `--from yaml` names it for any other file and for `-`, which reads standard input. Comments are not kept. The root struct is `Root`, or the name that `--root` gives.

The types follow from the values, by these rules:

- The root is a struct. All elements of a list share one type, and so do all values of a map.
- Strings, booleans and integers give `Str`, `Bool` and `Int`. Numbers of both kinds give `Float`, unless an integer among them would change. Values that share no type give `Data`, and so does a place without any value.
- An object is a map when all its values are objects with a key in common, under at least two keys. It is also a map when one of its keys is no identifier and its values are scalars of one type, or when it is empty. Any other object is a struct. The tables of TOML are objects too. The elements of a list and the values of a map are looked at together, so their struct has the keys of all of them.
- A `null`, or a key that only some of the objects have, gives an `Option`.
- A key that cannot name a field is kept with `as`, and the field gets a name made from it. A struct is named after its field.
- A map of structs whose name ends in `s` gets a block clause, and its entries are written as blocks.

TOML has four kinds of dates and times, which Stav has no type for. Each becomes a `Str` with the text that the document has, except that a `T` stands between date and time:

<!-- file: job.toml -->

```toml
since = 1979-05-27 07:32:00Z
mask = 0xff

[retry]
at = 07:32:00.1200
```

<!-- run: import job.toml -->

```stav
struct Root {
  since: Str
  mask:  Int
  retry: Retry
}

struct Retry {
  at: Str
}

since = "1979-05-27T07:32:00Z"
mask  = 255

retry { at = "07:32:00.1200" }
```

A YAML document is read by the core schema of YAML 1.2. Only `true` and `false`, also as `True` or `TRUE`, are booleans, so `no` and `on` are strings, and so are dates and `1_000`. `0o17` and `0xff` are integers, and `017` is 17. An alias stands for a copy of its node:

<!-- file: shops.yaml -->

```yaml
base: &base { country: no, since: 2001-12-14 }
shops:
  - *base
  - { country: se, since: 2004-02-29 }
```

<!-- run: import shops.yaml -->

```stav
struct Root {
  base:  Base
  shops: List<Shop>
}

struct Base {
  country: Str
  since:   Str
}

struct Shop {
  country: Str
  since:   Str
}

base { country = "no", since = "2001-12-14" }

shops = [{ country = "no", since = "2001-12-14" }, { country = "se", since = "2004-02-29" }]
```

What YAML has beyond such data is refused: a tag, the merge key `<<`, a key that is not a string, a file of several documents, a `%YAML` directive with another version than 1.2, an alias inside the node of its own anchor, and aliases that stand for more than 1 000 000 values and keys together.

The command infers no refinement, default, sum type or reference, because one document does not show which other values are valid.

Before it prints anything, the command evaluates the program and compares its value with the document. Every key, element and value must be there, a `null` included. The value may only add a `null` for a key that one object lacks and another in the same place has.

A document is refused with exit status 1 when it is not valid JSON, TOML 1.1 or YAML 1.2, when its root is not an object, when an object has a key twice, when an integer is outside `Int`, when a number is too large for a `Float` or is infinite or not a number, when a date of TOML does not exist, when it is larger than 4 MiB or nested deeper than 200 levels, and when its program would exceed a limit of Stav:

<!-- file: twice.json -->

```json
{ "port": 80, "host": "a", "port": 81 }
```

<!-- run: import twice.json -->

```text
error: the object has this key twice
  ┌─ twice.json:1:28
  │
1 │ { "port": 80, "host": "a", "port": 81 }
  │   ------                   ^^^^^^
  │   │                         
  │   first given here

```

A format that is not known is a usage error, with exit status 2. A file that cannot be read has exit status 3.

## `stav fmt`

`stav fmt` rewrites files in their canonical layout and uses the [canonical spelling](/reference/lexical-structure#byte-literals) for byte literals.

```sh
stav fmt app.stav lib/       # format files and directories in place
stav fmt --check .           # list the files that would change
stav fmt - < app.stav        # format standard input to standard output
```

Each path is a file, a directory or `-`:

- A file is formatted in place. Selecting the legacy JSON lock `stav.lock` gives migration guidance.
- A directory stands for every `.stav` file below it, in the order of their names. Entries whose names start with a dot are skipped, and so are symbolic links inside the directory. A symbolic link given on the command line is followed.
- `-` reads standard input and writes the formatted text to standard output.

A file of more than 4 MiB is refused. `--max-source-size <SIZE>` sets another limit, as it does for [`stav check`](#stav-check), and a package manifest and a lock keep 4 MiB.

With `--check`, nothing is changed. The command prints the name of every file whose layout would change, `<stdin>` for standard input, and exits with status 1 if there is any. A file with syntax errors is not formatted. Its errors are reported and the command exits with status 1.

A file that starts with a byte order mark or ends its lines with CRLF is refused by every other command. `stav fmt` repairs it: it removes the mark, writes LF line endings and then formats the file. A carriage return that does not end a line stays an error, and a file with any other error is left as it is.

Given this file:

<!-- file: server.stav -->

```stav
struct Server {
  name: Str
    port: Int where 1..=65535 = 80
  replicas: Int = 1
}
struct Root { servers: Map<Str, Server> = {} block server }


server web { name="web", port=8080
  replicas=3 }
server db { name = "db" }   # internal only
```

`--check` lists it:

<!-- run: fmt --check server.stav -->

```text
server.stav
```

and formatting it gives:

<!-- run: fmt - < server.stav -->

```stav
struct Server {
  name:     Str
  port:     Int where 1..=65535 = 80
  replicas: Int = 1
}
struct Root { servers: Map<Str, Server> = {} block server }

server web {
  name     = "web"
  port     = 8080
  replicas = 3
}
server db { name = "db" } # internal only
```

### The layout

The formatter works on the lossless syntax tree, so it never changes what a program means and never reorders anything. Formatting its own output again changes nothing.

- Indentation is two spaces.
- Each statement, field, variant and `match` arm goes on its own line. Commas that separate statements in a body that spans several lines become line breaks.
- A body, struct declaration or sum type written on one line stays on one line when it fits.
- A sum type on one line has no `|` before its first variant, except a sum with one variant, which keeps a leading `|` as written, as in `type Color = | Red`.
- An alias is written `type Name = Type`, with the type laid out as it is in a field and never with a `|` before it. The type starts on the line of `type`, unless a comment follows `=`. Then the comment stays after `=`, a comment on its own line between `=` and the type moves there, and the type starts on the next line, indented. A type too long for one line breaks inside, as a field type does.
- Lists, maps, argument lists and parameter lists stay on one line when they fit in 100 columns. Otherwise they put one element on each line, with a trailing comma.
- Runs of consecutive attributes, map entries, `let` bindings and `match` arms align their `=` or `=>`, and runs of consecutive struct fields align their types. A run is not aligned when its longest key is longer than 24 characters.
- Binary operators, `=`, `=>` and `->` have one space on each side. `:` has one space after it and none before it.
- Blank lines between elements are kept, and several in a row become one.
- Comments stay where they are. A comment on its own line stays before the element that follows it, and a comment at the end of a line stays at the end of that line.
- Strings are kept byte for byte, including multi-line strings and the expressions they interpolate.
- The file ends with exactly one line feed.

## `stav check`

`stav check <ENTRY>` loads the entry file and everything it imports and includes, and type checks the whole program without evaluating it, unless the entry names a host interface. It reports every error it finds and the warnings of the program. It exits with status 0 when there are no errors, warnings or not.

Checking `stav.pkg.stav` validates the manifest alone. Checking `stav.lock.stav` validates the lock alone and reports errors at their source. In a package directory, `stav check DIR` checks the manifest and any current lock independently, reporting manifest diagnostics first. If only the legacy lock exists, the command gives migration guidance. If neither lock exists, a valid manifest is sufficient. A directory check does not resolve dependencies or compare the pins with the manifest. Check the program entry to verify those as well.

When the entry names a [host interface](/guide/host-interfaces), with a `#! host` directive or a `stav.host.stav` file, the program is checked against the interface, which sets the root struct, the profile and the standard modules, so `--root`, `--profile` and `--std` do not apply. Its imports, part files and path literals may reach any file of the repository that holds it, as the application's own loader usually allows, so `--root-dir` defaults to the root of that repository, the nearest directory above the entry with `.git` or `.jj` below the home directory, and to the directory of the entry outside one. A `stav.pkg.stav` is then read from that root. The application may read less than the whole repository, so a file that `stav check` passes can still import something the application refuses.

A program that checks against its interface is then validated: `stav check` evaluates it under the default limits as far as its files and the interface decide, and reports the errors that no application can avoid, with exit status 1. Such an error means that every evaluation of the program fails, though the application may fail earlier with another error. [Evaluation errors](/guide/host-interfaces#evaluation-errors) says which errors only the application finds. A limit that stops validation is a note, which says where validation stopped. The errors that were found before the limit are reported too, and the note alone leaves the exit status at 0. With `--message-format json`, its `severity` is `note`. A location in a section of the interface is given in the interface file, with the name of the module or the part in the label. A program that names no interface is not validated, and `stav eval` reports its evaluation errors.

`stav check` always takes the file that it is given as the entry of the program. A part file that another file includes is therefore validated as if it stood alone, and may lack an attribute that the other file sets. Check the file that includes it instead.

A copy of an interface that a URL names is revalidated first when it is an hour old. When an entry is itself an interface, whose first line is `#! interface`, `stav check` checks it and reports its errors.

With `-` as the entry, `stav check` and [`stav eval`](#stav-eval) read the program from [standard input](#standard-input).

| Option | Meaning |
|---|---|
| `--offline` | Checks against the cached copy of an interface that a URL names, without revalidating it. Without a copy, the check fails. |
| `--max-source-size <SIZE>` | Sets the largest source file that the program may have. The size is a number of bytes, or a whole number directly before `KiB`, `MiB` or `GiB`, such as `16MiB`. The default is `4MiB`. |

The size limit keeps a file from somebody else from filling the memory, so raise it only for files that you trust. No size raises it above 1 GiB, or above 128 MiB on a 32-bit system. A higher limit costs time as well, because a check of a large file takes longer. The limit covers the entry, its imports and part files, the modules of `--std` and the files that supply labels to a [host interface](/guide/host-interfaces). A larger file of the program is [`E0706`](/reference/error-codes#e0706). A package, a manifest, a lock and the interface that a file names keep the limit of 4 MiB. An interface that is itself the entry is held to the option as well. `stav fmt` has the same option, and in every other command the limit is 4 MiB.

<!-- file: levels.stav -->

```stav
type Level = debug | info

struct Root { verbose: Bool = verbose(Level.debug) }

fn verbose(level: Level) -> Bool = match level {
  debug => true
  info  => false
  _     => false
}
```

<!-- run: check levels.stav -->

```text
warning[W0434]: this arm can never match
  ┌─ levels.stav:8:3
  │
8 │   _     => false
  │   ^
  │
  = help: remove it, or move it before the arms that cover it
```

<!-- run: check --max-source-size 100 levels.stav -->

```text
error[E0706]: `levels.stav` is larger than 100 bytes
 = help: split the file, or raise the limit with `--max-source-size`
```

## `stav eval`

`stav eval <ENTRY>` type checks the program, evaluates it and prints its value. When the program does not check, nothing is evaluated. When evaluation fails, nothing is printed on standard output. A file that names a [host interface](/guide/host-interfaces) is refused with exit status 2, as `stav why` and `stav call` refuse it, because the functions of an interface have no body.

| Option | Meaning |
|---|---|
| `-o json`, `--output json` | Prints pretty JSON. This is the default. |
| `-o toml` | Prints TOML. The printed value must be a struct or a map. |
| `-o yaml` | Prints YAML in block style. |
| `--canonical` | Prints canonical JSON (RFC 8785) on one line. It cannot be combined with `--output`. |
| `--path <ATTR>` | Prints only the attribute at this path. |
| `--fuel <STEPS>` | Sets the number of evaluation steps after which evaluation stops. The default is 50000000. |
| `--max-source-size <SIZE>` | Sets the largest source file that the program may have. The size is a number of bytes, or a whole number directly before `KiB`, `MiB` or `GiB`, such as `16MiB`. The default is `4MiB`. |
| `--watch` | Evaluates again after each change, until an interrupt. See [Watching](#watching). |

<!-- file: service.stav -->

```stav
struct Root {
  name:   Str = "web"
  port:   Int = 80
  labels: Map<Str, Str> = {}
}

labels."app.tier" = "frontend"
labels.team       = "core"
```

<!-- run: eval service.stav -->

```json
{
  "name": "web",
  "port": 80,
  "labels": {
    "app.tier": "frontend",
    "team": "core"
  }
}
```

<!-- run: eval -o yaml service.stav -->

```yaml
name: web
port: 80
labels:
  app.tier: frontend
  team: core
```

Canonical JSON sorts keys and has no whitespace, so equal values always print the same bytes:

<!-- run: eval --canonical service.stav -->

```json
{"labels":{"app.tier":"frontend","team":"core"},"name":"web","port":80}
```

### Standard input

With `-` as the entry, `stav check` and `stav eval` read the program from standard input. It behaves as a file `<stdin>` in the current directory, so its imports, part files and path literals start there, and so does the search for a `stav.host.stav` and a `stav.pkg.stav`. Diagnostics name `<stdin>`. The input may be as large as a source file. Write `./-` for a file with the name `-`.

<!-- run: eval --path port - < service.stav -->

```json
80
```

### Watching

`stav eval --watch app.stav` prints the value and evaluates again when a file of the program changes, until you interrupt it with Ctrl+C. It clears the terminal before each new run and then shows the value, or the diagnostics when there are errors.

The command watches every path that the last run asked for, also those that it did not find: the entry, imports and part files, standard modules, the manifest, the lock and the files of packages, and each place where a `stav.host.stav` can stand. So a program with a missing import recovers when the file appears. While a run fails, the paths of the last run that worked are watched too.

Every 200 ms the command compares whether each path exists, its size and its modification time. It misses a change that keeps all three. Of a directory it sees only that it appears or goes.

`--watch` needs a terminal on standard output and cannot be combined with `-` as the entry. Otherwise it ends with exit status 2.

### Selecting an attribute

`--path` takes an attribute path written the way diagnostics print paths. Keys are separated by dots. A key that contains anything other than ASCII letters, digits, `_` and `-` goes in double quotes, with the escapes of a string literal. An element of a list or set is named by its position, counted from zero, as in `--path servers.0`. A payload field of a variant follows the name of the variant, as in `--path build.native.features`. Quote the whole argument for the shell.

<!-- run: eval --path 'labels."app.tier"' service.stav -->

```json
"frontend"
```

<!-- run: eval -o toml --path labels service.stav -->

```toml
"app.tier" = "frontend"
team = "core"
```

A path that names no attribute is [`E0805`](/reference/error-codes#e0805):

<!-- run: eval --path owner service.stav -->

```text
error[E0805]: there is no attribute `owner`
```

JSON (including `--canonical`), TOML and YAML all refuse a `Bytes` value anywhere in the selected output. The diagnostic names its path, and the command prints no partial document.

TOML needs a table at the top, so an attribute that is not a struct or a map cannot be printed as TOML ([`E0804`](/reference/error-codes#e0804)):

<!-- run: eval -o toml --path port service.stav -->

```text
error[E0804]: cannot render `port` as TOML: TOML needs a table at the top
  ┌─ service.stav:3:17
  │
3 │   port:   Int = 80
  │                 ^^
```

### Fuel

`--fuel` sets the step limit. Raise it for a program that legitimately needs more work, or lower it to keep untrusted input cheap. The other limits keep their defaults. [Totality and limits](/reference/totality) describes how steps are counted.

## `stav call`

`stav call <ENTRY> <FUNCTION>` type checks the entry file as a library root, calls one function and prints its result with the formats `stav eval` uses. A library root has no root struct: the entry file is a module with declarations, top-level `let` bindings and imports. The function is named by its address, `describe` for a top-level function of the entry file, or `rules.describe` for a function of a module reached through an import alias.

| Option | Meaning |
|---|---|
| `--args <FILE>` | A JSON file holding an array with one element per parameter, or `-` for standard input. Without it the function takes no parameter. |
| `-o json`, `--output json` | Prints pretty JSON. This is the default. |
| `-o toml` | Prints TOML. The result must be a struct or a map. |
| `-o yaml` | Prints YAML in block style. |
| `--fuel <STEPS>` | Sets the number of evaluation steps after which the call stops. The default is 10000000. |
| `--memory <BYTES>` | Sets the total size in bytes of the values the call builds. The default is 536870912. |
| `--wall-time <MILLIS>` | Stops the call after this many milliseconds. Without it the call has no deadline. |
| `--fixture <FILE>` | Drives a `fetch` exchange with canned responses instead of a server. The file holds an array of rounds, each an array of responses, one per request, written as the canonical JSON of a variant with its fields. The command follows each `fetch` reply to the continuation it names, and prints the result of `done`. |
| `--profile <NAME>` | As for `check`: the profile the root is checked under. |

<!-- file: call.stav -->

```stav
struct Event {
  name:   Str
  weight: Int
}

fn describe(event: Event, suffix: Str) -> Str = "#{event.name}#{suffix}"
fn greeting() -> Str = "hi"
fn labels() -> Map<Str, Str> = { team = "core" }
```

<!-- file: args.json -->

```json
[{ "name": "toc", "weight": 3 }, "!"]
```

<!-- run: call call.stav describe --args args.json -->

```json
"toc!"
```

Each element of the array is converted to the type of its parameter. A value that does not fit is [`E0824`](/reference/error-codes#e0824), naming the parameter and the first path where the value differs, and the command exits with status 1. A key that appears twice in an object keeps the last value, as a JSON parser does, and an argument that the value model cannot hold at all, such as an integer beyond `Int`, is `E0824` too. An arguments file that cannot be read, is not JSON, or is not an array exits with status 3:

<!-- file: bad.json -->

```json
[{ "name": "toc", "weight": "x" }, "!"]
```

<!-- run: call call.stav describe --args bad.json -->

```text
error[E0824]: the value for the parameter `event` of `describe` does not fit `Event`: at `weight`, expected `Int`, found a `Str`
  ┌─ call.stav:6:4
  │
6 │ fn describe(event: Event, suffix: Str) -> Str = "#{event.name}#{suffix}"
  │    ^^^^^^^^
```

A function with no parameters needs no `--args`:

<!-- run: call call.stav greeting -->

```json
"hi"
```

The result is printed with the same formats as `stav eval`, so `-o toml` and `-o yaml` work the same way:

<!-- run: call -o toml call.stav labels -->

```toml
team = "core"
```

An argument for a sum type is its JSON form: a string for a variant without payload. A variant with payload has no form in an arguments file yet and fails with [`E0824`](/reference/error-codes#e0824). A canned response of `--fixture` does have one, an object with a single entry naming the variant and holding its fields, because it is the canonical JSON that `toJson` writes for a variant.

A result that the format cannot express, such as a list printed as TOML, is reported as an `error:` line on standard error and the command exits with status 1. `--fuel` and `--memory` apply to each evaluation, so preparing the top-level bindings and the call each get the full budget, and `--wall-time` bounds the call and not the preparation.

`stav call` has no host, so it registers no host function and no capability. A program that imports a host module fails the check at that import, as it does under `stav eval`. A program that talks to the network returns a `Reply` value instead, and `--fixture` runs the exchange it describes: the [requests as data](/guide/effects) page has an example. Without `--fixture` the reply is printed as it is, like any other value.

## `stav repl`

`stav repl` reads one construct after another and keeps a session of the declarations it accepted. A construct that starts with `struct`, `type`, `fn`, `import` or `let` is a declaration, and it joins the session when it checks. Every other construct is an expression, which is checked and evaluated with the session in scope, and its value is printed. Between constructs, a line whose first character is `#` is a comment and is skipped. A construct that does not check is reported and changes nothing, and neither does a declaration whose evaluation fails, such as `let n = 1 / 0`.

```text
$ stav repl
stav repl, one construct at a time, :help lists the commands
stav> struct Point { x: Int, y: Int }
stav> let origin = Point { x = 0, y = 0 }
{
  "x": 0,
  "y": 0
}
stav> fn scale(p: Point, n: Int) -> Point = p with {
  x = p.x * n
  y = p.y * n
}
stav> scale(origin, 3)
{
  "x": 0,
  "y": 0
}
stav> :quit
```

A construct may take several lines. After each line, the parser decides whether the text is complete, and a complete construct runs at once. More lines are read while a delimiter or a multi-line string is open, after an operator, and while an `if` expression has no `else`. All lines are kept as they are typed. A blank line ends an unfinished construct outside a multi-line string, and so does the end of the input, and its errors are reported then. An error that no further line can repair is reported at once, and the next line starts a new construct.

A complete line never waits for the next one. A file joins `true` and a next line `&& false`, but a session prints `true` and reports the second line. End the first line with the operator, or write parentheses around the expression.

The session is a file in the root directory that exists only in memory, and every other file is read from disk, so `import` works as it does for `stav check`, also after other declarations, standard modules come from `--std`, and the `stav.pkg.stav` of the root directory enables its packages. An `include` does not fit a session: it adds attributes to a root, and the session is not a root body, so it is reported and the value is declared instead.

An error shows the text that you typed under the name `<repl>`, with the line and the column in that text. An error in a file that `:load` read shows that file:

```text
stav> 10 + "ms"
error[E0401]: `+` needs two `Int` or two `Float` values, found `Int` and `Str`
  ┌─ <repl>:1:4
  │
1 │ 10 + "ms"
  │    ^
```

| Command | Meaning |
|---|---|
| `:help` | Prints the commands. |
| `:load <FILE>` | Adds the text of a file to the session, read under the root directory. |
| `:quit` | Ends the session, as the end of the input does. |
| `:reset` | Forgets every declaration. |
| `:show` | Prints the session. |
| `:type <EXPRESSION>` | Prints the type of an expression without evaluating it. |

| Option | Meaning |
|---|---|
| `-o json`, `--output json` | Prints pretty JSON. This is the default. |
| `-o toml`, `-o yaml` | Prints the other formats, as `stav eval` does. |
| `--fuel <STEPS>` | Sets the number of evaluation steps each construct gets. |
| `--memory <BYTES>` | Sets the total size in bytes of the values each construct builds. |
| `--no-history` | Keeps the history of a terminal in memory only. |
| `--profile <NAME>` | The profile the session is checked under. The default is `script`, which allows recursion between named functions. |
| `--root-dir <DIR>` | The directory that imports and includes cannot leave. The default is the current directory. |
| `--std <DIR>` | Serves the module `std/<name>` from the file `<DIR>/<name>.stav`. |

`:type` prints the type that the checker infers for an expression, also for a value that has no data form. The expression may take several lines, as any other construct:

```text
stav> :type 1 / 0
Int
stav> :type fn(n: Int) -> Int = n + 1
Fn(Int) -> Int
```

An expression is checked as the body of a function at the end of the session, so its type is inferred as it is in a file. `:type` writes the type without its refinements. A printed struct is an object of its fields, a variant with a payload is an object with one entry, and a variant without one is its name, as `toJson` writes them. A value with no data form, such as a function or a part, is reported when it is printed; a `let` that binds one is kept without printing it, and a later construct uses it. Each construct evaluates the bindings of the session again, so they count towards its limits. A `let` whose value the chosen format cannot express, such as an `Int` printed as TOML, is kept and printed by nothing.

The session is a library, so an attribute statement such as `x = 1` does not fit it; change a value with `e with { ... }`, or bind the new value to another name.

When standard input and standard output are a terminal, the command writes a banner and a `stav> ` prompt. Otherwise it writes neither, so a script is a transcript of the values it printed. Values go to standard output and diagnostics to standard error. Lines may end in CRLF, and a byte order mark at the start is ignored. Input that is not UTF-8 is reported, and the session goes on.

On a terminal, the lines of a construct can be edited together until it is complete:

| Key | Meaning |
|---|---|
| Enter | Runs a complete construct, and otherwise adds a line. A second Enter ends an unfinished construct. |
| Up, Down | Moves between the lines of a construct, and past them to an earlier or later construct. |
| Ctrl+R | Searches the earlier constructs for the text that follows. |
| Tab | Completes a name, a field or a command, or lists what fits. |
| Ctrl+C | Drops the construct and keeps the session. While a construct runs, it ends the command. |
| Ctrl+D | Ends the session when nothing is typed. |

Pasted lines are read like typed ones and run at the next Enter. The last 1 000 constructs are kept in `stav/repl_history` under `$XDG_STATE_HOME`, or under `~/.local/state` when that variable is not set. Only you can read the file, sessions that run at the same time share it, and a construct that starts with a space is left out. When the file cannot be used, the session warns and keeps the history in memory.

The editor is off when `TERM` is unset or `dumb`, and on systems other than Unix. The command then reads plain lines and writes `  ... ` before each further line of a construct.

The exit status is 0 when every construct succeeded and 1 when any was reported, including a `:load` of a file that cannot be read. It is 3 when the root directory cannot be read, which ends the command. `stav repl` has no host, so it has no host function and no capability, and a program that needs one uses the request model instead: see [requests as data](/guide/effects).

## `stav why`

`stav why <ENTRY> <PATH>` type checks and evaluates the program, then explains the value of one attribute: its value, and every contribution to it with its priority, whether it takes part in the value, and the `include` statements it came through. The contributions are listed with the winning priority first, then in the order of the statements. A `default(...)` that the default of an including part overrides has the winning priority but is listed as lost, as [merging](/reference/merging#defaults-through-include) shows.

| Option | Meaning |
|---|---|
| `<PATH>` | The attribute to explain, written as for [`eval --path`](#selecting-an-attribute). |
| `--fuel <STEPS>` | Sets the number of evaluation steps after which evaluation stops. The default is 50000000. |

<!-- file: why-service.stav -->

```stav
struct Root {
  port: Int = 80
  tags: List<Str> = []
}

include "./why-extra.stav"

port = force(443)
tags = ["core"]
```

<!-- file: why-extra.stav -->

```stav
port = default(8080)
tags = ["edge"]
```

<!-- run: why why-service.stav port -->

```text
port = 443
note: force, takes part in the value
  ┌─ why-service.stav:8:14
  │
8 │ port = force(443)
  │              ^^^

note: default, lost
  ┌─ why-extra.stav:1:16
  │
1 │ port = default(8080)
  │                ^^^^
  │
  ┌─ why-service.stav:6:1
  │
6 │ include "./why-extra.stav"
  │ -------------------------- included here

note: declared default, lost
  ┌─ why-service.stav:2:15
  │
2 │   port: Int = 80
  │               ^^
```

The first line is the path and its value as canonical JSON. Then each contribution names its priority and whether it won or lost, above the expression that wrote it. A contribution that came through `include` statements shows each of them with the label `included here`, the innermost first.

The contributions of the winning priority to a list or a set all take part, since they concatenate, and the others lose:

<!-- run: why why-service.stav tags -->

```text
tags = ["edge","core"]
note: plain, takes part in the value
  ┌─ why-extra.stav:2:8
  │
2 │ tags = ["edge"]
  │        ^^^^^^^^
  │
  ┌─ why-service.stav:6:1
  │
6 │ include "./why-extra.stav"
  │ -------------------------- included here

note: plain, takes part in the value
  ┌─ why-service.stav:9:8
  │
9 │ tags = ["core"]
  │        ^^^^^^^^

note: declared default, lost
  ┌─ why-service.stav:3:21
  │
3 │   tags: List<Str> = []
  │                     ^^
```

A path inside a value, such as `tags.0`, lists the places that wrote that part among the contributions that take part, with their `include` statements.

A `remove(...)` takes part when its priority is at least that of the contributions to the list, whether or not it removed an element. An `absent` takes part when it deleted its entry, and the path of that entry lists what wrote it and the `absent`, without a value:

<!-- file: why-removed.stav -->

```stav
struct Root {
  ports: List<Int> = []
  env:   Map<Str, Str> = {}
}

ports = [22, 80]
ports = remove(443)
ports = remove(22)

env    = { LANG = "C", TZ = "UTC" }
env.TZ = absent
```

<!-- run: why why-removed.stav ports -->

```text
ports = [80]
note: plain, takes part in the value
  ┌─ why-removed.stav:6:9
  │
6 │ ports = [22, 80]
  │         ^^^^^^^^

note: plain, takes part in the value
  ┌─ why-removed.stav:7:16
  │
7 │ ports = remove(443)
  │                ^^^

note: plain, takes part in the value
  ┌─ why-removed.stav:8:16
  │
8 │ ports = remove(22)
  │                ^^

note: declared default, lost
  ┌─ why-removed.stav:2:22
  │
2 │   ports: List<Int> = []
  │                      ^^
```

<!-- run: why why-removed.stav env.TZ -->

```text
note: plain, lost
   ┌─ why-removed.stav:10:24
   │
10 │ env    = { LANG = "C", TZ = "UTC" }
   │                        ^^^^^^^^^^

note: plain, takes part in the value
   ┌─ why-removed.stav:11:10
   │
11 │ env.TZ = absent
   │          ^^^^^^
```

The explanation is text in every `--message-format`, and `--color auto` colors it when standard output is a terminal. A hidden field or a deleted entry lists its contributions and prints no value. A path that names nothing is [`E0805`](/reference/error-codes#e0805), like `eval --path`:

<!-- run: why why-service.stav owner -->

```text
error[E0805]: there is no attribute `owner`
```

## `stav fix`

`stav fix <ENTRY> --edition <N>` moves the entry file to [edition](/reference/editions) `N`, together with every other file of its program that lies inside the root directory and is of an edition before `N`, such as the modules that it imports and the part files that it includes. The files of packages and the standard modules are never changed. A file that is already of edition `N` or a later one is left as it is.

The files move one edition at a time, by the rewrite rules of each edition, which keep every byte that the edition does not change. After every step, the command checks the program, evaluates it as `stav eval` does, and compares its value with the value before. A program that names a [host interface](/guide/host-interfaces) is checked only, because only the application evaluates it, and a note says that no value was compared. The files are written only when every step of every file succeeded, each to a temporary file beside it that is then renamed over it, so a file is never left half written. A symbolic link stays a link, and the file it names is written. Like `stav fmt`, the command refuses a read-only file, and then it writes no file at all.

A construct that no rule can rewrite is [E0733](/reference/error-codes#e0733), and a program whose value changed is [E0734](/reference/error-codes#e0734). In both cases the command reports every such error, changes no file and exits with status 1. A program that does not check or evaluate before the move is reported the same way. An edition that this release of Stav does not read is a usage error. [Moving to a new edition](/guide/moving-editions) explains the rules and what to do with each error.

| Option | Meaning |
|---|---|
| `--edition <N>` | The edition to move the files to. |
| `--offline` | Checks against the cached copy of an interface that a URL names, as [`stav check`](#stav-check) does. |

<!-- file: fix-main.stav -->

```stav
struct Root { port: Int = 80 }

port = 8080
```

<!-- run: fix fix-main.stav --edition 99 -->

```text
error: this release of Stav reads only edition 1, not edition 99
```

## `stav explain`

`stav explain` prints the explanation of a diagnostic code: when it is reported, a small program that reports it with the output, and how to fix it. The text is the entry of the code in [Error codes](/reference/error-codes), in Markdown.

<!-- run: explain E0104 -->

````text
An identifier is longer than 255 bytes. The message says how long it is.

Shorten the identifier to at most 255 bytes.
````

An unknown code is a usage error, with exit status 2.

## `stav fetch`

`stav fetch` resolves the dependencies of the package whose manifest `stav.pkg.stav` is in `DIR`, the current directory by default. It downloads every dependency and the dependencies it declares, unpacks them into the cache, and writes `stav.lock.stav` next to the manifest. The dependencies that are known at any moment download eight at a time, and the first package that fails stops the fetch. The lock records every package with its version and either its URL and the hash of its files, or its path, so that the next fetch and every later check use exactly the same files.

Fetch refuses to migrate a directory in the active package cache, including subdirectories of downloaded packages. When a directory outside the cache contains a valid legacy `stav.pkg`, `stav fetch DIR` renames it to `stav.pkg.stav` before resolving dependencies. If the destination already exists, fetch reports a conflict and preserves both entries. Preserve any symbolic link targets and make sure `stav.pkg.stav` works independently of `stav.pkg` before removing the legacy name.

<!-- file: stav.pkg.stav -->

```stav
name = "issue-links"
version = "0.3.0"

deps.markdown.url = "https://github.com/someone/stav-markdown/archive/v0.4.0.tar.gz"
```

A dependency may name a directory of the same machine instead of an archive, with `path` rather than `url`. The path is relative to the directory of the manifest, or absolute. Only the manifest of the program may declare one: in the manifest of a package it is [`E0726`](/reference/error-codes#e0726). Nothing is downloaded for it and nothing is cached. `stav fetch` reads its manifest, records the path and the version it found in `stav.lock.stav`, and fetches the packages it declares by `url` as usual. Every check then reads its files from the directory, so an edit is seen by the next `stav check` without a fetch. The check hashes the directory each time, and a check fails when the directory holds a link or a file it cannot read.

`stav fetch` prints nothing and writes `stav.lock.stav`. A program without dependencies gets an empty lock:

<!-- file: stav.pkg.stav -->

```stav
name = "app"
version = "1.0.0"
```

<!-- run: fetch -->

<!-- run: fmt --check stav.lock.stav -->

<!-- run: fmt - < stav.lock.stav -->

```stav
# Generated by stav fetch.
format   = 1
packages = exact({})
```

Format 1 has two top-level attributes. `format` is the integer literal `1`. `packages` is a literal map, which the renderer wraps in `exact(...)`. Each name occurs once. An entry has a version and either a path or a URL with a hash of `b3:` followed by 64 lowercase hexadecimal digits. The renderer writes `none` for unused fields. Declarations, interpolation and computed values are refused. Fetching again with the same pins and running `stav fmt DIR` repeatedly preserve the generated bytes.

To convert a legacy JSON lock, leave it named `stav.lock` and run `stav fetch DIR`. Fetch checks the pins, resolves the dependencies and writes the new document before removing the original. For conflicting names, symbolic links, an unsupported format or an interrupted conversion, see [Migrating a JSON lock](/guide/packages#migrating-a-json-lock).

With a lock present, `stav fetch` downloads only the packages missing from the cache, and checks each downloaded archive against the hash in the lock. A differing archive is [`E0722`](/reference/error-codes#e0722), and a manifest whose dependency URL differs from the lock is [`E0723`](/reference/error-codes#e0723). `--update` re-resolves every dependency and rewrites the lock, and `--update <NAME>` or `--update=<NAME>` does it for one:

```sh
stav fetch --update             # every dependency of the package in .
stav fetch --update markdown    # one dependency of the package in .
stav fetch --update markdown ../app   # one dependency of the package in ../app
```

If a locked dependency has only `stav.pkg` in its cached tree, plain fetch reports [`E0721`](/reference/error-codes#e0721). Once its archive contains `stav.pkg.stav`, use `stav fetch --update <NAME>` to download it again at the same URL and record the new hash. A full `--update` also refreshes that dependency. The old tree stays in the cache.

When two packages depend on one name with different URLs, the root manifest's own entry for the name decides. Without one, the fetch reports [`E0720`](/reference/error-codes#e0720), which names every package that declares the name. It reports it once every package was fetched, since the packages that declare a name are known only from their archives, so the fetch downloads the rest first.

The cache is `$XDG_CACHE_HOME/stav`, or `~/.cache/stav` when that variable is unset. A package is stored once per content hash under `pkgs/`, and a fetch that was interrupted leaves at most a staging directory under `tmp/`, which the next fetch removes.

An archive is untrusted data, so the fetch limits how much it reads: 64 MiB per archive, 256 MiB of files per package, 20 000 entries per package, paths of at most 32 components and 1024 bytes, 128 MiB of memory for an `xz` archive, and 1 GiB of files for the whole fetch. The last limit is checked as each archive is unpacked, so the archives still downloading can exceed it. `--max-archive`, `--max-expanded`, `--max-entries`, `--max-path-components`, `--max-path-bytes`, `--max-total` and `--max-xz` raise them for one run. Links, device files and paths that leave the archive's directory are refused.

A dependency that cannot be downloaded or unpacked, an archive without a package root ([`E0725`](/reference/error-codes#e0725)), and a lock of another format stop the command with status 1 and leave the lock unchanged. A download that fails and a directory that a path dependency names and cannot be read stop it too: they are I/O errors without a code, as a file that the command cannot read is.

## `stav lsp`

`stav lsp` runs the language server on standard input and output. An editor starts it and speaks the Language Server Protocol with it. It is not a command to type.

It gives every open document:

- **Diagnostics**, 150 ms after the last change: syntax errors, type errors, warnings and, for a configuration, the errors of evaluating it. The editor's evaluation stops after 2000000 steps, a twenty-fifth of what `stav eval` allows, so that a heavy configuration does not slow every keystroke; such a document shows a hint instead of its evaluation errors. A document that fails to load or parse shows only those failures, because what the checker would add then is mostly their consequence. Published diagnostics carry the version of the text that they describe.
- **Hover** with the type and doc comment of a name, at its uses and where it is declared.
- **Go to definition**, also into imported files, part files, standard modules and the files of packages.
- **Find references** of a binding, a parameter, a function, a type, a field, a variant or an import alias, in the programs of all open documents. Two aliases of one module are told apart. In a part file that is included under several structs, a field stands for the field of each of them. A block counts as a use of the field that it adds to.
- **Rename** of a binding, a parameter, a function, a struct, a sum type or an import alias, in the programs of all open documents. The programs are checked again with the new name before anything changes, and every name must still belong to the same declaration, so the programs evaluate to the same values. Otherwise the server refuses and says why, with the place that is in the way. With a renamed binding `level`, `Heading { level }` becomes `Heading { level = rank }`. The server refuses to rename:
  - a field or a variant, whose name is part of the value, and a type alias
  - a name that the host, a package or a standard module declares, and the root struct
  - a function or an import alias in a program that has an `FnName` type, and a struct or a sum type in a program that calls `parseJson`, `parseToml` or `fromData`, because data may hold the name
  - anything in a program with errors, or when a file has changed since it was checked

  A file that imports the renamed declaration and belongs to no open program is not changed. Open it, or a file whose program reads it, before you rename.
- **Code actions** that remove a diagnostic: the one close candidate for a misspelled name, the replacement that a help names in full, and a `_` before the name of a `let` that nothing reads. They are the [fixes](/reference/diagnostics#json-output) that `stav check` writes as JSON. The program is checked again with the edits before an action is offered, and every other open program that reads the edited file must need the same fix. A file of a package or of the standard modules is never edited.
- **Signature help** inside the parentheses of a call: the parameters with their types and defaults, the doc comment of the function, and the parameter that the argument at the cursor binds to, also in a method call and for a named argument. A function value shows its types by position. Built-in functions have no signature help.
- **Completion** of the declarations of a module, the variants of a sum type, the fields of a struct, the fields and block kinds of a body, the types in scope and the names in scope. It works on the line that is being typed.
- **Formatting** as `stav fmt` formats. A document that does not parse is left as it is.
- **The outline**: imports, declarations with their fields and variants, top-level `let` bindings and blocks.
- **Semantic highlighting**: every name is colored by what the checker resolved it to, so a variant, a field, a parameter and a module spelled alike look different. Declarations and built-ins such as `Int` and `max` are marked, and so are doc comments.

The server checks an open `stav.pkg.stav` or `stav.lock.stav` against its own schema and highlights it as data. Opening `stav.pkg` or `stav.lock` shows migration guidance, including for an unsaved file. A verified alias keeps the role of the selected package document.

Package checks use unsaved manifests and the unsaved current lock. They follow each document's symbolic links in order. At each file they prefer a buffer opened under the requested name, then its name in the resolved directory, then another alias. With no matching buffer they use the file on disk. Opening, editing or closing a buffer along the chain refreshes diagnostics for open programs.

A document that declares a struct named `Root` is checked as the entry of a configuration, the way `stav check` checks it. A part file is checked through the entry that includes it, which the server looks for in the part's directory and the directories above it, up to a directory that holds `stav.pkg.stav`, the legacy `stav.pkg`, `.git` or `.jj`. Any other document is checked as a library. An error in another file of the program is shown at the `import` or the `include` that leads to it. The document's directory is the import root, and a `stav.pkg.stav` there enables its packages, as `stav fetch` locked them. The server reads the open documents from the editor, unsaved changes included, and every other file from disk. Opening, editing or closing a source file refreshes the diagnostics of that file and of every open document whose check read it. Saving a document also refreshes diagnostics. When the editor supports file watching, changes to `.stav` files and the old names `stav.host`, `stav.lock` and `stav.pkg` trigger the same refresh.

| Option | Meaning |
|---|---|
| `--std <DIR>` | Serves `std/<name>` from `<DIR>/<name>.stav`. |
| `--profile script` | Checks every document that names no host interface under the `script` profile, which allows recursion. The default is `config`. An interface sets the profile of the documents that name it. |
| `--offline` | Never downloads a host interface that a URL names, and uses only the copies that are cached. A document whose interface has no copy gets `E0727`. |

A document that names a [host interface](/guide/host-interfaces) is checked against it, as `stav check` checks it, with the root of its repository as the import root. Once it checks, the server validates it as `stav check` does, and shows the errors that no application can avoid. It stops after the number of steps that it gives the evaluation of a configuration, which is less than `stav check` allows. A validation that reaches a limit shows the errors found before it and a hint. A document that has errors on its own and that another file includes or imports is no entry. When that file names the same interface, the document is checked and validated through it. So is a part file that names no interface. Go to definition opens the interface file. A copy of an interface that a URL names is used as it is, and revalidated in the background when it is an hour old, so a check never waits for the network. Before the first download of a URL, the server asks through the editor, once per URL in a session. Until the copy arrives, and when the download is declined, the document shows a note instead of its diagnostics. A failed download is tried again at most once a minute. A document that is itself an interface shows its own errors.

The server exits with status 0 when the editor shut it down before telling it to exit, and with status 1 otherwise, as the protocol asks.

## Selecting a program

`check`, `eval` and `why` share these options, and `call` shares `--root-dir`, `--std` and `--profile`.

| Option | Meaning |
|---|---|
| `--root <STRUCT>` | The root struct, declared in the entry file. The default is `Root`. |
| `--root-dir <DIR>` | The directory that imports, part files and path literals cannot leave. The default is the directory of the entry file. A file inside a `.git` or `.jj` directory is never read. |
| `--std <DIR>` | Serves the module `std/<name>` from the file `<DIR>/<name>.stav`. |
| `--profile <NAME>` | The profile the root is checked under. `config`, the default, refuses recursion; `script` allows recursion between named functions and recursive types that stop at a value. |

The `stav` command takes one entry file. A program that embeds Stav can evaluate several entry files as one program, which [embedding in Rust](/guide/embedding) shows.

### Profiles

The `config` profile is total by construction: the checker refuses recursion, so evaluation always terminates within the limits. The `script` profile allows recursion between named functions, which makes the step and depth limits the only bound on how long a call runs. The same program checks under `script`:

<!-- file: recursive.stav -->

```stav
struct Root { n: Int = fact(4) }

fn fact(n: Int) -> Int = if n <= 1 { 1 } else { n * fact(n - 1) }
```

<!-- run: check --profile script recursive.stav -->

```text
```

Without `--profile script` the same file fails with [`E0610`](/reference/error-codes#e0610), whose note names the profile. Under `script` the call API evaluates the recursion, and [`E0617`](/reference/error-codes#e0617) or [`E0611`](/reference/error-codes#e0611) stops a recursion that does not terminate. `script` also allows a recursive struct or sum type that has a value holding no value of itself, as [types](/reference/types) describes; `config` refuses every recursive type.

### The root struct

The entry file is a body of the root struct. Choosing another struct with `--root` evaluates the same file against another schema:

<!-- file: modes.stav -->

```stav
struct Dev { debug: Bool = true }

struct Root { debug: Bool = false }
```

<!-- run: eval --root Dev modes.stav -->

```json
{
  "debug": true
}
```

<!-- run: eval --root Prod modes.stav -->

```text
error[E0710]: there is no root struct `Prod`
  ┌─ modes.stav:1:1
  │
1 │ struct Dev { debug: Bool = true }
  │ ^
  │
  = help: declare `struct Prod { ... }` in the entry file
```

### The root directory

Files can only reach files inside their import root. By default that is the directory of the entry file, so an import that climbs out of it is [`E0702`](/reference/error-codes#e0702):

<!-- file: project/shared/site.stav -->

```stav
let region = "eu-north"
```

<!-- file: project/conf/main.stav -->

```stav
import "../shared/site.stav" as site

struct Root { region: Str = site.region }
```

<!-- run: eval project/conf/main.stav -->

```text
error[E0702]: the import path `../shared/site.stav` leaves its import root
  ┌─ project/conf/main.stav:1:8
  │
1 │ import "../shared/site.stav" as site
  │        ^^^^^^^^^^^^^^^^^^^^^
```

`--root-dir` widens the import root. The entry file must lie inside it.

<!-- run: eval --root-dir project project/conf/main.stav -->

```json
{
  "region": "eu-north"
}
```

### Standard modules

Imports of the form `"std/<name>"` name standard modules, which the host serves. The `stav` command has none of its own. `--std` names a directory to serve them from:

<!-- file: std/net.stav -->

```stav
## The port a service listens on by default.
fn default_port(tls: Bool) -> Int = if tls { 443 } else { 80 }
```

<!-- file: app/main.stav -->

```stav
import "std/net" as net

struct Root { port: Int = net.default_port(true) }
```

<!-- run: eval --std std app/main.stav -->

```json
{
  "port": 443
}
```

Without `--std`, the module does not exist:

<!-- run: eval app/main.stav -->

```text
error[E0701]: there is no module `std/net`
  ┌─ app/main.stav:1:8
  │
1 │ import "std/net" as net
  │        ^^^^^^^^^
```

[Imports and modules](/guide/modules) describes imports in full.

### Packages

When the directory of the entry file holds a `stav.pkg.stav`, `check`, `eval` and `call` read it with the `stav.lock.stav` next to it, as [`stav fetch`](#stav-fetch) wrote it. The program and every package it imports may then import a declared dependency with `pkg/<name>`, or one module of it with `pkg/<name>/<module>`. The files come from the cache, so a program always checks against the exact packages the lock records. Without a manifest, `pkg/...` is an unsupported import path.

A locked package that is not in the cache is [`E0721`](/reference/error-codes#e0721), and a lock that does not describe the manifests is [`E0723`](/reference/error-codes#e0723). Run `stav fetch` for the first and `stav fetch --update` for the second.

## Exit status

| Status | Meaning |
|---|---|
| 0 | Success. Warnings do not change the status. |
| 1 | A diagnostic is an error, `fmt --check` found a file that would change, `fix` found a construct that needs a manual change, or `fetch` could not resolve, download or verify a dependency. |
| 2 | The command line is wrong, for example an unknown option or value, `init` found the name `app.stav` taken, an edition that `fix` cannot move a file to, `eval --watch` has no terminal or reads standard input, or `eval`, `why` or `call` was given a file that names a host interface, which only the application can evaluate. |
| 3 | A file or a stream could not be read or written outside of diagnostics, for example a missing entry file, an arguments file that is not a JSON array, or a fixture that does not answer the requests of an exchange. |

<!-- run: eval missing.stav -->

```text
error: cannot read `missing.stav`: no such file or directory
```
