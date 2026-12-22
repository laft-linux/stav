# Lexical structure

This page describes how Stav source text is split into tokens: the encoding of a file, comments, names, numbers, strings, byte literals and paths, and where a line break ends a statement.

## Source files

A Stav source file has the extension `.stav` and is UTF-8 text.

- A file must not start with a byte order mark. One is reported as [E0101](/reference/error-codes#e0101).
- Lines end with a line feed. A carriage return anywhere in a file, including inside a string, is [E0114](/reference/error-codes#e0114).
- A file that is not valid UTF-8 cannot be read at all. The `stav` command reports it as [E0701](/reference/error-codes#e0701).
- The language sets no largest size. The program that embeds Stav decides how large a source file may be, and refuses a larger one with [E0706](/reference/error-codes#e0706). The limit is 4 MiB unless the host sets [another one](/guide/embedding#the-size-of-a-source-file). [`stav check`](/reference/cli#stav-check) and [`stav eval`](/reference/cli#stav-eval) take it from `--max-source-size`.

The formatter, the checker and the evaluator all work on the same tokens, so a file that lexes cleanly behaves the same in every command.

## Whitespace

Spaces and horizontal tabs separate tokens. Any other Unicode whitespace character outside strings and comments is [E0102](/reference/error-codes#e0102), because it is invisible in most editors and almost always pasted by accident. A character that cannot start any token is [E0113](/reference/error-codes#e0113).

Line feeds are tokens of their own. They separate statements, list items, map entries and match arms. The rules that decide when a line break continues an expression are described under [line breaks](#line-breaks).

## Comments

A `#` outside a string starts a comment that runs to the end of the line.

```stav
# The port the server listens on.
let port = 8080 # Trailing comments are fine too.
```

A comment that starts with `#! ` and is the first thing on its line, after any spaces and tabs, is a directive. Indentation never decides whether a comment is a directive, so formatting a file never changes which of its comments are directives. `#! edition 1` among the leading lines declares the [edition](/reference/editions) of the file, which the language reads before the rest of the file. Every other directive, such as `#! host editor`, which names the [host interface](/guide/host-interfaces) of a file, is an ordinary comment to the language, and tools read it.

A comment that starts with `##` followed by a space or the end of the line is a doc comment. Consecutive doc comment lines form one block, which documents the `struct`, `type`, `fn`, top-level `let`, field or variant that directly follows it. Only `##` lines may stand between the block and its item. A blank line or any other comment, including one that starts with `###`, ends the block. A block that documents nothing, because it ends before its item or stands before something else such as a statement or the end of the file, is warning [W0101](/reference/error-codes#w0101). Doc comments are Markdown. Tools such as a language server or a host program can show them next to the item they describe.

```stav
## A web upstream.
struct Upstream {
  ## The base URL, with its scheme.
  url:    Str
  ## The share of traffic, from 1 to 100.
  weight: Int where 1..=100 = 10
}
```

## Identifiers

An identifier names a binding, a field, a function, a variant or a block. It starts with an ASCII letter or `_`, and continues with letters, digits and `_`.

```text
IDENT       = ident_start { ident_char | "-" ident_char | "." digit { digit } }
ident_start = "a"..."z" | "A"..."Z" | "_"
ident_char  = ident_start | digit
digit       = "0"..."9"
```

Two more characters can appear inside an identifier:

- A `-` belongs to the identifier when a letter, a digit or `_` follows it directly. `xdg-utils` and `on-failure` are single identifiers.
- A `.` belongs to the identifier when a digit follows it directly. `openssl1.1` and `Apache-2.0` are single identifiers, while `a.b` is a field access.

Because of the first rule, a minus between two names needs spaces to be a subtraction. `a - 1` subtracts one from `a`, but `a-1` is the identifier `a-1`. The formatter always writes binary operators with spaces around them.

<!-- file: names.stav -->

```stav
struct Root { names: List<Str> = [] }

let xdg-utils = "kebab case"
let openssl1.1 = "a dotted version"
let a = 5
let b = a - 1

names = [xdg-utils, openssl1.1, "#{b}"]
```

<!-- run: eval names.stav -->

```json
{
  "names": [
    "kebab case",
    "a dotted version",
    "4"
  ]
}
```

Without the spaces, `a-1` is looked up as a name of its own:

<!-- file: minus.stav -->

```stav
struct Root { n: Int = 0 }

let a = 5

n = a-1
```

<!-- run: check minus.stav -->

```text
error[E0302]: unknown name `a-1`
  ┌─ minus.stav:5:5
  │
5 │ n = a-1
  │     ^^^
```

Identifiers are case sensitive and at most 255 bytes long ([E0104](/reference/error-codes#e0104)).

### Naming conventions

The names of structs and sum types must start with an uppercase letter ([E0205](/reference/error-codes#e0205)). Functions, fields, bindings and variants are usually written in `snake_case` or `kebab-case`. Variants may use any identifier, so that values such as `Apache-2.0` can be variants.

## Keywords

These words are reserved and cannot be used as identifiers:

```text
let fn struct type match try if else for in import include as part self
true false none absent where block
```

A keyword cannot name a binding, a field, a variant or a bare label. To use a keyword as a map key or a block label, quote it:

<!-- file: keywords.stav -->

```stav
struct Service { port: Int = 0 }

struct Root {
  words:    Map<Str, Int> = {}
  services: Map<Str, Service> = {} block service
}

words       = { "in" = 1, "match" = 2, plain = 3 }
words."for" = 4

service "in" { port = 1 }
```

<!-- run: eval -o toml keywords.stav -->

```toml
[words]
for = 4
in = 1
match = 2
plain = 3

[services.in]
port = 1
```

`absent` is a keyword because it deletes a map entry instead of giving a value.

The names of the built-in types are not keywords, and most are reserved. Declaring a struct or a sum type named `Bool`, `Int`, `Float`, `Str`, `Path`, `Data`, `List`, `Set`, `Map`, `Option`, `Ref`, `Part` or `Fn` is [E0301](/reference/error-codes#e0301). A declaration named `Bytes`, `FnName` or `Result` shadows the built-in type in that file, with warning [W0301](/reference/error-codes#w0301).

## Symbol words

A symbol word is an identifier followed directly, without whitespace, by a version, a variant, or an option-constraint group, or by any combination. Symbol words exist so that a host program can offer compact literals for its own [symbol types](/reference/types#symbol-types), such as references to packages.

```text
SYMWORD = IDENT [ "@" verpart ] [ ":" varpart ] [ optgroup ]
verpart = verchar { verchar }
verchar = "a"..."z" | "A"..."Z" | digit | "." | "_" | "~"
varpart = "a"..."z" { "a"..."z" | digit | "_" }
optgroup = "{" { anychar - ( "{" | "}" | linefeed | "#" | "\"" ) } "}"
```

The group is a flat `{...}` on the same line: it ends at the first `}` that is not inside a `"..."` literal and holds no `{`, no line break and no `#`. Only a lowercase identifier takes the group, so a constructor call written without a space, such as `Ci{..}`, stays a struct literal. Because a lowercase word takes the group, a block body glued to it on one line, such as `if c{a=1}`, is not a block; write a space before the brace.

| Source | Tokens |
|---|---|
| `llvm@19.1:static` | one symbol word with name `llvm`, version `19.1` and variant `static` |
| `ripgrep:static` | one symbol word with name `ripgrep` and variant `static` |
| `mesa{vulkan=amd,!x11}` | one symbol word with name `mesa` and the constraint group `{vulkan=amd,!x11}` |
| `openssl1.1` | one identifier |
| `port: Int` | the identifier `port`, the punctuation `:` and the type name `Int` |

The `@` character appears nowhere else in Stav. An `@` next to whitespace is [E0105](/reference/error-codes#e0105):

<!-- file: at.stav -->

```stav
struct Root { tool: Str = "" }

tool = llvm @19
```

<!-- run: check at.stav -->

```text
error[E0105]: `@` is only allowed inside a symbol word
  ┌─ at.stav:3:13
  │
3 │ tool = llvm @19
  │             ^
  │
  = help: write the name and version without spaces, like `name@1.2`
```

A `:` that is followed directly by a lowercase letter makes a symbol word, so a field declaration needs a space after its colon. Writing `port:Int` is [E0206](/reference/error-codes#e0206):

<!-- file: colon.stav -->

```stav
struct Root {
  port:Int = 0
}
```

<!-- run: check colon.stav -->

```text
error[E0206]: expected `name: Type`, found `port:Int` without a space
  ┌─ colon.stav:2:3
  │
2 │   port:Int = 0
  │   ^^^^^^^^
  │
  = help: write `port: Int` with a space after `:`
```

A symbol word is valid only where the expected type is a symbol type whose host accepts symbol words. The `stav` command declares no symbol types, so there every symbol word is [E0420](/reference/error-codes#e0420):

<!-- file: symword.stav -->

```stav
struct Root { tool: Str = "" }

tool = llvm@19
```

<!-- run: check symword.stav -->

```text
error[E0420]: the symbol word `llvm@19` is only valid where a symbol type is expected
  ┌─ symword.stav:3:8
  │
3 │ tool = llvm@19
  │        ^^^^^^^
```

## Numbers

```text
INT     = dec_int | "0x" hex { hex | "_" } | "0o" oct { oct | "_" } | "0b" bin { bin | "_" }
dec_int = "0" | nonzero { digit | "_" }
nonzero = "1"..."9"
digits  = digit { digit | "_" }
FLOAT   = dec_int "." digits [ exp ] | dec_int exp
exp     = ( "e" | "E" ) [ "+" | "-" ] digits
```

- `Int` values are signed 64-bit integers. A literal that does not fit is [E0107](/reference/error-codes#e0107).
- `Float` values are finite IEEE 754 binary64 numbers. A float literal too large to be finite is also [E0107](/reference/error-codes#e0107).
- `_` separates digit groups and is ignored.
- There are no negative literals. `-1` is the unary minus applied to `1`.
- A number followed directly by letters, as in `0ad`, is [E0103](/reference/error-codes#e0103).
- A decimal integer, and the whole part of a float, starts with `0` only when it is the single digit `0`. So `0`, `0.5` and `1e05` are valid, while `0755`, `00` and `01.5` are [E0106](/reference/error-codes#e0106). Many tools read `0755` as an octal number, so Stav refuses it instead of silently reading the decimal 755. Write `0o755` for the octal number. The digits after a radix prefix may start with `0`, as in `0o0755` and `0x00ff`.

<!-- file: numbers.stav -->

```stav
struct Root {
  ints:   List<Int> = []
  floats: List<Float> = []
}

ints   = [42, 1_000_000, 0x1f, 0o755, 0b1010, -7]
floats = [0.5, 2_500.25, 1.0e-3, 2e3]
```

<!-- run: eval numbers.stav -->

```json
{
  "ints": [
    42,
    1000000,
    31,
    493,
    10,
    -7
  ],
  "floats": [
    0.5,
    2500.25,
    0.001,
    2000.0
  ]
}
```

## Strings

Stav has three forms of string literals: single-line strings, multi-line strings and raw strings. All of them produce values of type `Str`.

### Single-line strings

A single-line string is delimited by `"` and must end on the line it starts on ([E0108](/reference/error-codes#e0108)). It understands these escapes:

| Escape | Meaning |
|---|---|
| `\\` | a backslash |
| `\"` | a double quote |
| `\n`, `\t`, `\r`, `\0` | a line feed, a tab, a carriage return, a NUL character |
| `\#` | a literal `#`, so `\#{` is a literal `#{` |
| `\u{X}` | the Unicode scalar value with 1 to 6 hexadecimal digits `X` |

Any other escape is [E0109](/reference/error-codes#e0109). A string interpolates every `#{expression}` it contains, as described under [interpolation](#interpolation). A `$` has no meaning, so `${HOME}` passes through unchanged. When the name in the braces is a binding in scope, the text still stays as it is, and [W0116](/reference/error-codes#w0116) points at it, unless the string is a raw or a multi-line string.

### Multi-line strings

A multi-line string holds file contents and scripts. Apart from interpolation, its content is taken verbatim.

- The opening `"""` must be followed directly by a line break ([E0110](/reference/error-codes#e0110)).
- The closing `"""` must be the first text on its line ([E0111](/reference/error-codes#e0111)). The whitespace before it is the indentation prefix.
- Every content line must start with exactly the indentation prefix, byte for byte, or consist only of whitespace ([E0112](/reference/error-codes#e0112)).
- The value is formed by removing the prefix from every line, turning lines of only whitespace into empty lines, joining the lines with line feeds and adding one final line feed. A string without content lines is empty.
- There are no backslash escapes. `\n`, a trailing `\` and `$` are kept as written. The one exception is `\#{`, which writes a literal `#{`.
- The content cannot contain `"""`.

In this example the closing delimiter is indented by four spaces, so four spaces are removed from every line:

<!-- file: multi.stav -->

```stav
struct Root { text: Str = "" }

text = """
    line one
      indented

    line three
    """
```

<!-- run: eval multi.stav -->

```json
{
  "text": "line one\n  indented\n\nline three\n"
}
```

### Raw strings

`r"..."` is a raw single-line string, and `r"""..."""` is a raw multi-line string with the same layout rules as other multi-line strings. Raw strings have no escapes and no interpolation, which makes them the natural form for regular expressions. A raw single-line string cannot contain `"`.

A raw string can put one or more `#` between the `r` and its opening quotes. It then ends at the first closing quotes followed by at least that number of `#`, so it can contain quotes. Whatever follows is read as usual, so `r#"a"# rest` is the string `a` and a comment. `r#"a "b" c"#` is `a "b" c`, `r##"x"#y"##` is `x"#y`, and `r#"""..."""#` is a raw multi-line string that can contain `"""`. The `#` must come directly before the quotes: any other `r#` is the identifier `r` followed by a comment. A hashed raw string that is not closed is [`E0108`](/reference/error-codes#e0108).

The three forms side by side:

<!-- file: strings.stav -->

```stav
struct Root {
  text:   Str = ""
  script: Str = ""
  re:     Str = ""
  raw:    Str = ""
}

let user = "deploy"

text   = "tab\there, quote \", backslash \\, hash \#{x}, e-acute \u{e9}"
script = """
  printf '%s\n' "${HOME}"
  echo "#{user}"
  echo \#{literal}
  """
re     = r"\d+\.\d+ #{kept}"
raw    = r"""
  raw #{kept}
    \n stays
  """
```

<!-- run: eval strings.stav -->

```json
{
  "text": "tab\there, quote \", backslash \\, hash #{x}, e-acute é",
  "script": "printf '%s\\n' \"${HOME}\"\necho \"deploy\"\necho #{literal}\n",
  "re": "\\d+\\.\\d+ #{kept}",
  "raw": "raw #{kept}\n  \\n stays\n"
}
```

With hashes, a pattern can quote and a script can hold `"""`:

<!-- file: raw-hashes.stav -->

```stav
struct Root { pattern: Str = "", script: Str = "" }

pattern = r#"^"[^"]*"$"#
script  = r#"""
  printf '%s\n' """quoted"""
  """#
```

<!-- run: eval raw-hashes.stav -->

```json
{
  "pattern": "^\"[^\"]*\"$",
  "script": "printf '%s\\n' \"\"\"quoted\"\"\"\n"
}
```

### Interpolation

`#{expression}` inside a single-line or multi-line string evaluates the expression and inserts its text. The expression is type checked, and its type must be one of these:

| Type | Text |
|---|---|
| `Str` | the string itself |
| `Int` | the decimal number, with `-` for negative values |
| `Float` | the shortest text that reads back as the same number, such as `0.1` or `1e-7` |
| `Bool` | `true` or `false` |
| a variant without payload | the name of the variant |
| a symbol type | the canonical text of the symbol |
| `Ref<T>` | the label the reference names |

Any other type is [E0421](/reference/error-codes#e0421). To insert UTF-8 bytes, first handle the result of [`decodeUtf8`](/reference/builtins#conversion) and interpolate the decoded string. To insert a list, join it into a string first with [`join`](/reference/builtins). Line breaks inside `#{ }` are ignored, so a long expression may span several lines.

<!-- file: interpolation.stav -->

```stav
type Level = debug | info | warn

struct Root {
  text: Str = ""
  bad:  Str = ""
}

let hosts = ["a", "b"]

text = "#{1} #{-2} #{2.5} #{0.1} #{1e-7} #{true} #{Level.warn} #{join(hosts, ",")}"
bad  = "#{hosts}"
```

<!-- run: check interpolation.stav -->

```text
error[E0421]: cannot interpolate a value of type `List<Str>`
   ┌─ interpolation.stav:11:11
   │
11 │ bad  = "#{hosts}"
   │           ^^^^^
   │
   = help: join the elements with `join(...)`
```

Without the last line, the program evaluates:

<!-- file: interpolation.stav -->

```stav
type Level = debug | info | warn

struct Root { text: Str = "" }

let hosts = ["a", "b"]

text = "#{1} #{-2} #{2.5} #{0.1} #{1e-7} #{true} #{Level.warn} #{join(hosts, ",")}"
```

<!-- run: eval interpolation.stav -->

```json
{
  "text": "1 -2 2.5 0.1 1e-7 true warn a,b"
}
```

## Byte literals

Both forms produce a value of type `Bytes`. The prefix touches the opening quote, and the closing quote must be on the same line. In a block header, a quote touching the block name `b` or `b64` starts a string label, and in an expression the same prefix starts a byte literal.

| Form | Contents |
|---|---|
| `b"..."` | Printable ASCII from space through `~`, with `\xNN` for any byte. Each escape takes exactly two hexadecimal digits. Write `\x22` for `"` and `\x5c` for `\`. |
| `b64"..."` | Standard base64 with `+` and `/`, zero pad bits and the required `=` padding. Whitespace is an error. |

`b""` is empty. In `b"#{x}"` the four characters between the quotes are literal bytes. Neither form interpolates. An invalid byte literal is [E0115](/reference/error-codes#e0115).

The formatter and the checked Stav source renderer use the shorter spelling, counting the prefix, quotes, escapes and padding. In the escaped spelling they leave printable ASCII as written except for the quote and backslash, and use lowercase hex digits for every escape. On a tie they use the escaped spelling.

Here the two NUL bytes take less space in base64. For NUL followed by `ab`, both spellings take nine characters.

<!-- file: literals.stav -->

```stav
let empty = b64""
let zeroes = b"\x00\x00"
let tied = b64"AGFi"
```

<!-- run: fmt - < literals.stav -->

```stav
let empty = b""
let zeroes = b64"AAA="
let tied = b"\x00ab"
```

## Path literals

```text
PATH     = ( "./" | "../" ) { pathchar }
pathchar = "a"..."z" | "A"..."Z" | digit | "." | "_" | "-" | "+" | "@" | "=" | "," | "/"
```

A path literal starts with `./` or `../` and produces a value of type `Path`.

- A path is relative to the directory of the file that contains it, and `.` and `..` are resolved lexically.
- The resolved path must stay inside the import root of the file ([E0702](/reference/error-codes#e0702)).
- There are no absolute path literals. An absolute path on another system is a string.
- Stav never reads the file a path names. A `Path` value is its import root and the normalized path inside it, and the host decides what to do with it.
- In JSON, TOML and YAML, a `Path` renders as `./` and its path relative to its import root, and the import root itself renders as `.`. The text never depends on the working directory or on where the import root lies, so the same files render the same everywhere. A program with several import roots can hold two paths with the same relative path in different roots. They are different values that render as the same text, so `==` between them is false and a `Set<Path>` that holds both renders that text twice.
- `Checked::render_stav` writes a path relative to the destination file's parent directory. With import root `app`, it writes `app/files/x.conf` as `path("../files/x.conf")` in `app/sub/out.stav`. It refuses a path from another import root.

The `stav` command uses the directory of the entry file as the import root, so the JSON output below uses paths relative to that directory.

<!-- file: paths.stav -->

```stav
struct Root {
  patch: Path = ./default.patch
  files: List<Path> = []
  config: Path = ./none
}

files = [./fixes/one.patch, ./conf/../extra/./two.conf]
config = path("./My Files/site.conf")
```

<!-- run: eval paths.stav -->

```json
{
  "patch": "./default.patch",
  "files": [
    "./fixes/one.patch",
    "./extra/two.conf"
  ],
  "config": "./My Files/site.conf"
}
```

- A path with a character that `pathchar` cannot spell, such as a space or a non-ASCII letter, is written `path("...")` with the path as a string. The call takes exactly one single-line string literal without interpolation. Its text need not start with `./` or `../`, so `path("a.txt")` is the path `./a.txt`. An empty text, one that starts with `/` and one with a control character are [E0709](/reference/error-codes#e0709), and one that leaves the import root is [E0702](/reference/error-codes#e0702). A call of the bare name `path` always builds a path, whatever `let` or parameter of that name is in scope, and a top-level function cannot be called `path`.

## Punctuation and operators

```text
punctuation  { } [ ] ( ) , = . ?. ?? : -> => .. ..= |
operators    + - * / % ++ == != < <= > >= && || !
```

The meaning and precedence of the operators are described in [Expressions and statements](/reference/expressions).

## Line breaks

A line break ends a statement, a list item, a map entry, a struct field or a match arm. A comma does the same, so `a = 1, b = 2` is two statements on one line. A line break is ignored, and the expression continues on the next line, in these cases:

1. Inside parentheses `( ... )` and inside an interpolation `#{ ... }`.
2. After a token that cannot end an expression: `{ [ ( , = . ?. ?? : -> => | + - * / % ++ == != < <= >= && || ! try` and the keywords `in`, `else`, `where`, `import`, `include` and `as`.
3. Before a token that cannot start a statement: `. ?. ?? && || ++ else | =>`.

A line that starts with `+`, `-` or `*` does not continue the previous line, so break long arithmetic after the operator instead of before it. Other text after a complete statement on the same line is [E0210](/reference/error-codes#e0210).

<!-- file: lines.stav -->

```stav
struct Root {
  total: Int = 0
  url:   Str = ""
  flags: List<Str> = []
}

let base = 1_000

total = base +
  250 +
  (5 * 3)
url = "https://example.org"
  ++ "/api"
  ++ "/v1"
flags = [
  "--verbose"
  "--color"
]
```

<!-- run: eval lines.stav -->

```json
{
  "total": 1265,
  "url": "https://example.org/api/v1",
  "flags": [
    "--verbose",
    "--color"
  ]
}
```
