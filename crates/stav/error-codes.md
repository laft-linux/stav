# Error codes

Every diagnostic that Stav reports carries a stable code. An error code starts with `E` and a warning code with `W`. A code never changes its meaning once it has been released, and a retired code is never reused. This page lists every code, explains when it is reported, shows a small program that triggers it together with the real output of the `stav` command, and says how to fix it.

[Diagnostics](/reference/diagnostics) explains how to read the output itself.

The first digits of a code name the area it belongs to.

| Range | Area |
| --- | --- |
| `E01xx` | [Lexical structure](#lexical-errors) |
| `E02xx` | [Syntax](#syntax-errors) |
| `E03xx` | [Names and declarations](#names-and-declarations) |
| `E04xx` | [Types](#types) |
| `E05xx` | [Merging](#merging) |
| `E06xx` | [Evaluation, `self`, totality and limits](#evaluation) |
| `E07xx` | [Files, imports and roots](#files-imports-and-roots) |
| `E08xx` | [Checks on the final value and rendering](#final-value-and-rendering) |
| `W0xxx` | [Warnings](#warnings), numbered like the errors of the same area |

## Summary

| Code | Meaning |
| --- | --- |
| [E0101](#e0101) | invalid UTF-8 or a byte order mark |
| [E0102](#e0102) | a whitespace character other than space and tab |
| [E0103](#e0103) | a number directly followed by letters |
| [E0104](#e0104) | an identifier longer than 255 bytes |
| [E0105](#e0105) | `@` outside a symbol word |
| [E0106](#e0106) | a decimal number with a leading zero |
| [E0107](#e0107) | a number out of range |
| [E0108](#e0108) | an unterminated string |
| [E0109](#e0109) | an unknown escape sequence |
| [E0110](#e0110) | an opening `"""` not followed by a line break |
| [E0111](#e0111) | a closing `"""` that is not the first text on its line |
| [E0112](#e0112) | a line of a multi-line string without the common indentation |
| [E0113](#e0113) | an unexpected character |
| [E0114](#e0114) | a carriage return |
| [E0115](#e0115) | an invalid byte literal |
| [E0201](#e0201) | a statement that is neither an attribute nor a block |
| [E0202](#e0202) | a block inside a literal |
| [E0203](#e0203) | a positional argument after a named one |
| [E0204](#e0204) | an argument given twice |
| [E0205](#e0205) | a type name that starts with a lowercase letter |
| [E0206](#e0206) | `name:Type` without a space after the colon |
| [E0207](#e0207) | chained comparisons |
| [E0208](#e0208) | a declaration or import below the top level |
| [E0209](#e0209) | a statement in a library |
| [E0210](#e0210) | a syntax error |
| [E0211](#e0211) | nesting deeper than the parser allows |
| [E0212](#e0212) | interpolation in an import path or an attribute key |
| [E0213](#e0213) | an import after another item |
| [E0214](#e0214) | a declaration in a part file |
| [E0301](#e0301) | a declaration or variant named like a built-in type or a priority marker |
| [E0302](#e0302) | an unknown name |
| [E0303](#e0303) | `self` without a field that an enclosing block declares |
| [E0304](#e0304) | a declaration that the prelude already makes |
| [E0305](#e0305) | a binding used in its own definition or before it |
| [E0306](#e0306) | a name, field or key given more than once |
| [E0307](#e0307) | a call of a priority marker while a binding of that name is in scope |
| [E0308](#e0308) | two struct fields with the same output key |
| [E0309](#e0309) | a field key that interpolates an expression |
| [E0310](#e0310) | an attribute set twice in one body, where the host asks for unique attributes |
| [E0401](#e0401) | a type mismatch |
| [E0410](#e0410) | a recursive type |
| [E0411](#e0411) | a type that cannot be a map key or a set element |
| [E0412](#e0412) | a function, a part or a capability in a field |
| [E0413](#e0413) | a nested `Option` |
| [E0414](#e0414) | `Ref<T>` without exactly one target map |
| [E0415](#e0415) | an invalid regular expression literal |
| [E0420](#e0420) | a symbol word where no symbol type is expected |
| [E0421](#e0421) | a value that cannot be turned into a string |
| [E0430](#e0430) | a type that cannot be inferred |
| [E0431](#e0431) | `Int` and `Float` mixed in arithmetic |
| [E0432](#e0432) | a variant pattern that does not fit the variant |
| [E0433](#e0433) | alternatives that bind different names |
| [E0434](#e0434) | a `match` that is not exhaustive |
| [E0435](#e0435) | a `part` whose struct is unknown |
| [E0436](#e0436) | an attribute path through a value without attributes |
| [E0437](#e0437) | a block without the label it needs |
| [E0438](#e0438) | a label on a block that takes none |
| [E0439](#e0439) | a tagged block label that names no variant |
| [E0440](#e0440) | an unknown block kind |
| [E0441](#e0441) | `default`, `force` or `exact` inside an expression |
| [E0442](#e0442) | a part included into a body of another struct |
| [E0443](#e0443) | a block name shared by fields |
| [E0444](#e0444) | wrong arguments in a call or a type |
| [E0445](#e0445) | a function name that names no function of the type, or has no address |
| [E0446](#e0446) | `try` outside a function whose return fits |
| [E0447](#e0447) | a `block` clause on a field of the wrong type |
| [E0448](#e0448) | a `match` binding that looks like a misspelled variant |
| [E0449](#e0449) | `absent` or `remove(...)` where they contribute nothing |
| [E0450](#e0450) | a symbol literal that a type with a complete set of values does not list |
| [E0501](#e0501) | conflicting values at equal priority |
| [E0502](#e0502) | tagged blocks that select different variants |
| [E0503](#e0503) | `Data` values of different shapes at equal priority |
| [E0504](#e0504) | a late whole value with competing contributions at equal or lower priority |
| [E0600](#e0600) | an internal error |
| [E0601](#e0601) | integer overflow |
| [E0602](#e0602) | a float that is not finite |
| [E0603](#e0603) | division by zero |
| [E0604](#e0604) | an index out of range, a missing key or an unknown variant |
| [E0605](#e0605) | a duplicate computed key in a map literal or comprehension |
| [E0606](#e0606) | `self` where it cannot be used |
| [E0607](#e0607) | a cycle of `self` dependencies in a block instance or constructed struct value |
| [E0608](#e0608) | `fail(...)` was called |
| [E0609](#e0609) | an invalid computed regular expression |
| [E0610](#e0610) | a recursive function |
| [E0611](#e0611) | the step limit was exceeded |
| [E0612](#e0612) | a size limit was exceeded |
| [E0613](#e0613) | a symbol whose text the host rejects |
| [E0614](#e0614) | a host value that names no input or does not fit its type |
| [E0615](#e0615) | a host function panicked |
| [E0616](#e0616) | the work was cancelled or its deadline passed |
| [E0617](#e0617) | the depth limit was exceeded |
| [E0618](#e0618) | a host function stopped the call |
| [E0619](#e0619) | an evaluation needs the value of an opaque field |
| [E0620](#e0620) | `toJson` encountered a byte sequence |
| [E0701](#e0701) | a file or module that does not exist or cannot be read |
| [E0702](#e0702) | a path that leaves its import root |
| [E0703](#e0703) | an import or include cycle |
| [E0704](#e0704) | an unsupported import or include path |
| [E0705](#e0705) | a path that is not a regular file |
| [E0706](#e0706) | a source file larger than the limit of the host |
| [E0707](#e0707) | an import in a prelude file |
| [E0708](#e0708) | an entry file listed twice |
| [E0709](#e0709) | a `path(...)` that names no path, or a function named `path` |
| [E0710](#e0710) | no root struct |
| [E0720](#e0720) | two packages depend on one name with different URLs and the root manifest has no entry for it |
| [E0721](#e0721) | a locked package that is not in the cache, or whose tree in the cache has no manifest |
| [E0722](#e0722) | an extracted tree does not match the lock |
| [E0723](#e0723) | the lock does not match the manifest |
| [E0724](#e0724) | a manifest that is not data only, a bad dependency name, a dependency without exactly one of `url` and `path`, or a bad archive URL |
| [E0725](#e0725) | an archive without a package root |
| [E0726](#e0726) | a package that declares a dependency by path |
| [E0727](#e0727) | a host interface that cannot be found, read, fetched or used |
| [E0728](#e0728) | a declaration form of a host interface outside one |
| [E0729](#e0729) | a mistake in naming a host interface, in a `#! host` directive or a `stav.host.stav` file |
| [E0730](#e0730) | a malformed, repeated or misplaced `#! edition` directive |
| [E0731](#e0731) | an edition that this release of Stav does not read |
| [E0732](#e0732) | a file of an edition that its program does not accept |
| [E0733](#e0733) | a construct that moving a file to the next edition cannot rewrite |
| [E0734](#e0734) | a program that evaluates to another value after its files moved to a newer edition |
| [E0735](#e0735) | a package that needs a newer Stav |
| [E0801](#e0801) | a required field without a value |
| [E0802](#e0802) | a reference to a block that does not exist |
| [E0803](#e0803) | a value that violates a refinement |
| [E0804](#e0804) | a value that cannot be rendered in the requested JSON, TOML or YAML format |
| [E0805](#e0805) | an attribute that does not exist or does not convert |
| [E0806](#e0806) | a value that fails a `check` of its struct |
| [E0807](#e0807) | a value or schema that cannot be written as Stav data |
| [E0808](#e0808) | a schema that a data reader does not support |
| [E0809](#e0809) | a data document that cannot be read |
| [E0821](#e0821) | a capability that reaches a rendered value |
| [E0824](#e0824) | an argument of a dynamic call that does not fit its parameter |
| [E0825](#e0825) | a persisted continuation that no longer names a function of the expected type |
| [E0826](#e0826) | a parameter or a type that a host gives an expression is wrong |
| [W0101](#w0101) | a doc comment that documents nothing |
| [W0116](#w0116) | a `${name}` in a string that names a binding |
| [W0301](#w0301) | a declaration that shadows a built-in type name |
| [W0302](#w0302) | a binding named like a variant of the expected type |
| [W0303](#w0303) | a `let` that nothing reads |
| [W0434](#w0434) | a `match` arm that can never match |
| [W0607](#w0607) | a provisional cycle of `self` dependencies inside one body |
| [W0703](#w0703) | a part file included twice into one body |
| [W0727](#w0727) | a cached host interface that could not be revalidated |

## Lexical errors

These are reported while a file is split into tokens. A file with a lexical error is not type checked.

### E0101

The file is not valid UTF-8, or it starts with a byte order mark. Stav source files are UTF-8 without a byte order mark.

To fix it, save the file as UTF-8 without a byte order mark. `stav fmt` removes the mark from a file without other errors.

### E0102

The file contains a whitespace character other than a space, a tab or a line feed, outside of strings and comments. The message names the character by its code point, for example `U+00A0` for a non-breaking space, which is easy to type by accident and invisible in most editors.

To fix it, replace the character with a plain space.

### E0103

A number is directly followed by letters, so the text is neither a number nor a name.

<!-- file: e0103.stav -->

```stav
struct Root { size: Int = 0 }

size = 10mb
```

<!-- run: check e0103.stav -->

```text
error[E0103]: `10mb` is not a valid token
  ┌─ e0103.stav:3:8
  │
3 │ size = 10mb
  │        ^^^^
  │
  = help: separate the number from the name, or start the name with a letter
```

Separate the number from the name, or start the name with a letter. Units are not part of the language, so write `size = 10` and name the field after its unit, as in `size_mb`.

### E0104

An identifier is longer than 255 bytes. The message says how long it is.

Shorten the identifier to at most 255 bytes.

### E0105

An `@` appears outside a symbol word. The only place `@` may appear is directly between a name and a version, without whitespace on either side, as in `llvm@19`.

<!-- file: e0105.stav -->

```stav
struct Root { tool: Str = "" }

tool = llvm @19
```

<!-- run: check e0105.stav -->

```text
error[E0105]: `@` is only allowed inside a symbol word
  ┌─ e0105.stav:3:13
  │
3 │ tool = llvm @19
  │             ^
  │
  = help: write the name and version without spaces, like `name@1.2`
```

Remove the whitespace. A symbol word is only accepted where the host expects a symbol type, see [E0420](#e0420).

### E0106

A decimal number starts with `0` but is more than the single digit `0`. Many tools read a number such as `0755` as octal, so a file mode written that way would silently be the decimal 755. Stav refuses it instead. The rule covers the whole part of a float too, so `01.5` is refused, while `0.5` and `1e05` are valid.

<!-- file: e0106.stav -->

```stav
struct Root { mode: Int = 0 }

mode = 0755
```

<!-- run: check e0106.stav -->

```text
error[E0106]: number `0755` has a leading zero
  ┌─ e0106.stav:3:8
  │
3 │ mode = 0755
  │        ^^^^
  │
  = help: write `0o755` for an octal number, or remove the leading zero
```

Write `0o755` for an octal number, or remove the leading zero for a decimal one.

### E0107

An integer literal does not fit in a signed 64-bit integer, or a float literal is too large to be finite.

<!-- file: e0107.stav -->

```stav
struct Root { big: Int = 0 }

big = 9223372036854775808
```

<!-- run: check e0107.stav -->

```text
error[E0107]: integer `9223372036854775808` does not fit in a signed 64-bit integer
  ┌─ e0107.stav:3:7
  │
3 │ big = 9223372036854775808
  │       ^^^^^^^^^^^^^^^^^^^
  │
  = help: the largest integer is 9223372036854775807
```

Use a smaller number. The largest `Int` is 9223372036854775807. The smallest one has no literal, because the minus sign is an operator, so write `(-9223372036854775807 - 1)` for it.

### E0108

A string is not closed before the end of its line. Single-line strings cannot contain a line break.

<!-- file: e0108.stav -->

```stav
struct Root { name: Str = "" }

name = "unfinished
```

<!-- run: check e0108.stav -->

```text
error[E0108]: unterminated string
  ┌─ e0108.stav:3:8
  │
3 │ name = "unfinished
  │        ^
  │
  = help: close the string with `"` before the end of the line
```

Close the string on the same line. For text that spans lines, use a multi-line string that starts with `"""`.

### E0109

A single-line string contains a backslash escape that Stav does not know. The escapes are `\\`, `\"`, `\n`, `\t`, `\r`, `\0`, `\#` and `\u{...}`.

<!-- file: e0109.stav -->

```stav
struct Root { pattern: Str = "" }

pattern = "\d+"
```

<!-- run: check e0109.stav -->

```text
error[E0109]: unknown escape `\d`
  ┌─ e0109.stav:3:12
  │
3 │ pattern = "\d+"
  │            ^^
  │
  = help: write `\\` for a literal backslash
```

Write `\\` for a literal backslash, or use a raw string such as `r"\d+"`, which has no escapes at all.

### E0110

The opening `"""` of a multi-line string is not followed directly by a line break. The same code is reported when a multi-line string starts inside a single-line string.

<!-- file: e0110.stav -->

```stav
struct Root { script: Str = "" }

script = """echo hi
  """
```

<!-- run: check e0110.stav -->

```text
error[E0110]: the opening `"""` must be followed directly by a line break
  ┌─ e0110.stav:3:10
  │
3 │ script = """echo hi
  │          ^^^^^^^^^^
  │
  = help: start the content of the string on the next line
```

Start the content of the string on the line after the opening `"""`.

### E0111

The closing `"""` of a multi-line string is not the first text on its line.

<!-- file: e0111.stav -->

```stav
struct Root { script: Str = "" }

script = """
  echo hi"""
```

<!-- run: check e0111.stav -->

```text
error[E0111]: the closing `"""` must be the first text on its line
  ┌─ e0111.stav:4:10
  │
4 │   echo hi"""
  │          ^^^
  │
  = help: move the closing `"""` to a line of its own
```

Put the closing `"""` on a line of its own. The whitespace before it sets the indentation that is removed from every line.

### E0112

A line of a multi-line string does not start with the indentation of the closing `"""`. Every line must start with exactly that whitespace, unless it is blank.

<!-- file: e0112.stav -->

```stav
struct Root { script: Str = "" }

script = """
  echo one
 echo two
  """
```

<!-- run: check e0112.stav -->

```text
error[E0112]: line does not start with the indentation of the closing `"""`
  ┌─ e0112.stav:5:1
  │
5 │  echo two
  │ ^^
  │
  = help: start every line of the string with 2 spaces
```

Indent every line at least as far as the closing `"""`, or move the closing `"""` further left.

### E0113

The file contains a character that starts no token, such as a single `&`. When a likely meaning exists, the help says what to write instead. A text in single quotes on one line is one error, because strings use double quotes.

<!-- file: e0113.stav -->

```stav
struct Root { a: Int = 0 }

a = 1 & 2
```

<!-- run: check e0113.stav -->

```text
error[E0113]: unexpected character `&`
  ┌─ e0113.stav:3:7
  │
3 │ a = 1 & 2
  │       ^
  │
  = help: write `&&` for logical and
```

Remove the character or replace it as the help suggests.

### E0114

The file contains a carriage return. Stav files end their lines with a line feed only, so a carriage return is an error anywhere, even inside a string.

Save the file with LF line endings. `stav fmt` writes them for a file that ends its lines with CRLF and has no other errors.

### E0115

A [byte literal](/reference/lexical-structure#byte-literals) is malformed. Close it on the same line. In `b"..."`, write printable ASCII directly and use `\x` followed by two hexadecimal digits for every other byte. A quote inside the value is `\x22` and a backslash is `\x5c`. In `b64"..."`, use the standard base64 alphabet, zero pad bits and the required padding, without whitespace.

<!-- file: e0115.stav -->

```stav
struct Root { payload: Bytes = b"\n" }
```

<!-- run: eval e0115.stav -->

```text
error[E0115]: invalid character or escape in byte literal
  ┌─ e0115.stav:1:34
  │
1 │ struct Root { payload: Bytes = b"\n" }
  │                                  ^^
  │
  = help: write printable ASCII directly and other bytes as a backslash, x and two hex digits
```

## Syntax errors

These are reported while a file is parsed. Parsing recovers after an error, so one run reports as many independent syntax errors as it can.

### E0201

A statement starts with a name that is followed by neither `=` nor `{`. A statement in a body either assigns an attribute or opens a block.

<!-- file: e0201.stav -->

```stav
struct Root { port: Int = 0 }

port 8080
```

<!-- run: check e0201.stav -->

```text
error[E0201]: expected `=` or `{` after `port`, found `8080`
  ┌─ e0201.stav:3:6
  │
3 │ port 8080
  │      ^^^^
```

Write `port = 8080` to set an attribute, or `name { ... }` to open a block. A block label must also be followed by `{`, and an attribute key by `=`.

### E0202

A block appears inside a list, map or struct literal. Blocks are statements, and literals contain values.

<!-- file: e0202.stav -->

```stav
struct Server { port: Int = 80 }

struct Root { servers: List<Server> = [] }

servers = [{ server { port = 1 } }]
```

<!-- run: check e0202.stav -->

```text
error[E0202]: a block cannot appear inside a literal
  ┌─ e0202.stav:5:14
  │
5 │ servers = [{ server { port = 1 } }]
  │              ^^^^^^
  │
  = help: write `key = { ... }` to set a nested value
```

Write the nested value as a literal, for example `servers = [{ port = 1 }]`.

### E0203

A positional argument follows a named argument.

<!-- file: e0203.stav -->

```stav
struct Root { a: Int = 0 }

fn add(x: Int, y: Int) -> Int = x + y

a = add(x = 1, 2)
```

<!-- run: check e0203.stav -->

```text
error[E0203]: positional argument after a named argument
  ┌─ e0203.stav:5:16
  │
5 │ a = add(x = 1, 2)
  │                ^
  │
  = help: move positional arguments before named ones
```

Put every positional argument before the named ones, as in `add(2, y = 1)`.

### E0204

A call names the same argument twice, or names an argument that a positional argument already gave.

<!-- file: e0204.stav -->

```stav
struct Root { a: Int = 0 }

fn add(x: Int, y: Int) -> Int = x + y

a = add(1, y = 2, y = 3)
```

<!-- run: check e0204.stav -->

```text
error[E0204]: argument `y` is given more than once
  ┌─ e0204.stav:5:19
  │
5 │ a = add(1, y = 2, y = 3)
  │                   ^
  │
  = help: remove one of the arguments
```

Give each argument once.

### E0205

The name of a `struct` or `type` declaration starts with a lowercase letter. Type names start with an uppercase letter, which is how Stav tells types from values.

<!-- file: e0205.stav -->

```stav
struct server { port: Int }

struct Root { a: Int = 0 }
```

<!-- run: check e0205.stav -->

```text
error[E0205]: type name `server` must start with an uppercase letter
  ┌─ e0205.stav:1:8
  │
1 │ struct server { port: Int }
  │        ^^^^^^
  │
  = help: rename it to `Server`
```

Rename the type as the help suggests.

### E0206

A field or parameter is written `name:Type` without a space. Without the space, `port:Int` reads as a single symbol word.

<!-- file: e0206.stav -->

```stav
struct Root {
  port:Int = 80
}
```

<!-- run: check e0206.stav -->

```text
error[E0206]: expected `name: Type`, found `port:Int` without a space
  ┌─ e0206.stav:2:3
  │
2 │   port:Int = 80
  │   ^^^^^^^^
  │
  = help: write `port: Int` with a space after `:`
```

Write `port: Int` with a space after the colon.

### E0207

Comparison operators are chained, as in `a < b < c`. A comparison gives a `Bool`, which cannot be compared again.

<!-- file: e0207.stav -->

```stav
struct Root { ok: Bool = false }

ok = 1 < 2 < 3
```

<!-- run: check e0207.stav -->

```text
error[E0207]: comparison operators cannot be chained
  ┌─ e0207.stav:3:12
  │
3 │ ok = 1 < 2 < 3
  │            ^
  │
  = help: join the comparisons with `&&`, as in `a < b && b < c`
```

Join the comparisons with `&&`, as in `1 < 2 && 2 < 3`.

### E0208

A declaration (`struct`, `type`, `fn`) or an `import` appears inside a body or a block. Declarations and imports are only allowed at the top level of a file.

<!-- file: e0208.stav -->

```stav
struct Root { a: Int = 0 }

fn f() -> Int = 1

if true {
  struct Inner { b: Int }
}
```

<!-- run: check e0208.stav -->

```text
error[E0208]: `struct` is only allowed at the top level of a file
  ┌─ e0208.stav:6:3
  │
6 │   struct Inner { b: Int }
  │   ^^^^^^
  │
  = help: move it to the top level of the file
```

Move the declaration to the top level of the file.

### E0209

A library, that is a file loaded through `import`, contains statements. A library holds declarations, top-level `let` bindings and imports. Only entry files and part files contribute values.

`e0209.stav`:

<!-- file: e0209.stav -->

```stav
import "./e0209-lib.stav" as lib

struct Root { port: Int = lib.port }
```

`e0209-lib.stav`:

<!-- file: e0209-lib.stav -->

```stav
let port = 80

port = 8080
```

<!-- run: check e0209.stav -->

```text
error[E0209]: a library cannot contain statements
  ┌─ e0209-lib.stav:3:1
  │
3 │ port = 8080
  │ ^^^^
  │
  = help: move the statement into an entry file or a part file
```

Move the statement into the entry file, or into a part file that the entry file includes.

### E0210

The parser found a token it did not expect. The message says what it expected and what it found. Common causes are a lowercase type name, an `if` expression without `else`, an unclosed bracket, a `..` that is not the last item of a variant pattern, and an `if`, `match`, `let` or `fn` expression used as an operand without parentheses.

<!-- file: e0210.stav -->

```stav
struct Root { port: int = 80 }
```

<!-- run: check e0210.stav -->

```text
error[E0210]: expected a type, found `int`
  ┌─ e0210.stav:1:21
  │
1 │ struct Root { port: int = 80 }
  │                     ^^^
  │
  = help: type names start with an uppercase letter
```

Fix the syntax as the message and the help describe.

### E0211

The source nests deeper than the parser allows, for example with hundreds of nested brackets. The limit protects the parser from running out of stack.

Split the expression into smaller parts with `let` bindings.

### E0212

An import path or an attribute key contains `#{}` interpolation. Both must be known before anything is evaluated, so they are plain strings.

<!-- file: e0212.stav -->

```stav
struct Root { env: Map<Str, Str> = {} }

let name = "HOME"

env."#{name}" = "/root"
```

<!-- run: check e0212.stav -->

```text
error[E0212]: an attribute key cannot contain interpolation
  ┌─ e0212.stav:5:6
  │
5 │ env."#{name}" = "/root"
  │      ^^^^^^^
  │
  = help: write the key as a plain string
```

Write the key as a plain string. To build a map with computed keys, use a map comprehension, or a block whose label is an interpolated string.

### E0213

An `import` comes after another item of the file.

`e0213.stav`:

<!-- file: e0213.stav -->

```stav
struct Root { a: Int = lib.a }

import "./e0213-lib.stav" as lib
```

`e0213-lib.stav`:

<!-- file: e0213-lib.stav -->

```stav
let a = 1
```

<!-- run: check e0213.stav -->

```text
error[E0213]: `import` must come before every other item
  ┌─ e0213.stav:3:1
  │
3 │ import "./e0213-lib.stav" as lib
  │ ^^^^^^
  │
  = help: move the import to the start of the file
```

Move every import to the start of the file.

### E0214

A part file declares a `struct`, `type` or `fn`. Part files contain statements, `let` bindings and imports, and are type checked against the body that includes them.

`e0214.stav`:

<!-- file: e0214.stav -->

```stav
struct Root { a: Int = 0 }

include "./e0214-part.stav"
```

`e0214-part.stav`:

<!-- file: e0214-part.stav -->

```stav
fn helper() -> Int = 1

a = helper()
```

<!-- run: check e0214.stav -->

```text
error[E0214]: a part file cannot contain a `fn` declaration
  ┌─ e0214-part.stav:1:1
  │
1 │ fn helper() -> Int = 1
  │ ^^
  │
  = help: move the declaration into a library and import it
```

Move the declaration into a library and import it in the part file.

## Names and declarations

### E0301

A declaration uses a reserved name. Either a `struct`, a `type` or a variant is named after a built-in type (`Bool`, `Int`, `Float`, `Str`, `Path`, `Data`, `List`, `Set`, `Map`, `Option`, `Ref`, `Part` or `Fn`), or a top-level function or payload variant is named after a priority marker (`default`, `force` or `exact`), which a bare call always means. A variant named after a type usually comes from `type T = Int | Str`, which reads as a union of types. Stav has no union types, and a sum with payloads, such as `| int(v: Int) | str(v: Str)`, holds one of several types.

<!-- file: e0301.stav -->

```stav
struct Path { dir: Str }

struct Root { a: Int = 0 }
```

<!-- run: check e0301.stav -->

```text
error[E0301]: `Path` is the name of a built-in type
  ┌─ e0301.stav:1:8
  │
1 │ struct Path { dir: Str }
  │        ^^^^
  │
  = help: choose another name
```

The same code covers a function named after a priority marker:

<!-- file: e0301-marker.stav -->

```stav
struct Root { port: Int = 80 }

fn force(p: Int) -> Int = p

port = force(8080)
```

<!-- run: check e0301-marker.stav -->

```text
error[E0301]: `force` is a priority marker
  ┌─ e0301-marker.stav:3:4
  │
3 │ fn force(p: Int) -> Int = p
  │    ^^^^^
  │
  = help: choose another name, because a call of this name is always the marker
```

Choose another name.

### E0302

A name does not resolve. It is neither a binding in scope, nor a declaration, nor a variant of the expected sum type. The same code covers a missing field of a struct, a missing variant of a sum type, a missing parameter in a named argument, an unknown import alias, a missing member of an imported library and a method that a capability's opaque type does not register. When a close name exists, the help suggests it.

<!-- file: e0302.stav -->

```stav
type Level = debug | info | warn | error

struct Root { level: Level = info }

level = debgu
```

<!-- run: check e0302.stav -->

```text
error[E0302]: unknown name `debgu`, which is not a variant of `Level`
  ┌─ e0302.stav:5:9
  │
5 │ level = debgu
  │         ^^^^^
  │
  = help: did you mean `debug`?
```

Fix the spelling, or declare the name.

### E0303

`self` is not followed by a field that an enclosing block declares. `self.f` looks for `f` in the struct of the innermost enclosing block, then in the blocks around it. A part stops the search at its own struct. The same code is reported for a bare `self` that is not followed by a field. A field default searches only its own struct, never enclosing blocks. A missing field is reported at the declaration, regardless of where that struct is used.

<!-- file: e0303.stav -->

```stav
struct Server { port: Int = 80, url: Str = "" }

struct Root { server: Server = {} }

server { url = "http://localhost:#{self.prt}" }
```

<!-- run: check e0303.stav -->

```text
error[E0303]: no enclosing block has a field `prt`
  ┌─ e0303.stav:5:41
  │
5 │ server { url = "http://localhost:#{self.prt}" }
  │                                         ^^^
  │
  = help: did you mean `port`?
```

A matching field in an enclosing instance cannot make this default valid:

<!-- file: e0303-default.stav -->

```stav
struct Q { x: Int, r: Int = self.k }
struct Parent { k: Int = 2, q: Q }
struct Root { parent: Parent }

parent { q { x = 0 } }
```

<!-- run: check e0303-default.stav -->

```text
error[E0303]: no enclosing block has a field `k`
  ┌─ e0303-default.stav:1:34
  │
1 │ struct Q { x: Int, r: Int = self.k }
  │                                  ^
  │
  = help: did you mean `r` or `x`?
```

Name a field that the default's own struct declares, or write the expression in a body where the enclosing block is visible. [Late-bound self](/guide/self) explains the search.

### E0304

A file declares a name that the host's prelude already declares. Prelude declarations are in scope in every file, so a second declaration with the same name would hide one of them. The `stav` command has no prelude, so only programs that a host checks can report this.

Rename the declaration.

### E0305

A `let` binding uses a binding that is defined after it, or itself. Bindings are evaluated in order, and each one only sees the bindings before it. The same code is reported when top-level bindings and functions depend on each other in a cycle.

<!-- file: e0305.stav -->

```stav
struct Root { a: Int = 0 }

let a = b + 1
let b = 2
```

<!-- run: check e0305.stav -->

```text
error[E0305]: `b` is used in its own definition or before it
  ┌─ e0305.stav:3:9
  │
3 │ let a = b + 1
  │         ^
  │
  = help: a `let` can only use the declarations before it
```

Move the binding that is used before the one that uses it.

### E0306

A name is declared twice in one place: two declarations with the same name in a file, two fields or two parameters with the same name, the same key twice in a map or struct literal, or the same field twice in a variant pattern.

<!-- file: e0306.stav -->

```stav
struct Root {
  port: Int = 80
  port: Int = 443
}
```

<!-- run: check e0306.stav -->

```text
error[E0306]: `port` is declared more than once
  ┌─ e0306.stav:3:3
  │
2 │   port: Int = 80
  │   ---- first declared here
3 │   port: Int = 443
  │   ^^^^
  │
  = help: rename or remove one of the declarations
```

Rename or remove one of them.

### E0307

A bare call of a priority marker name, `default`, `force` or `exact`, while a `let`, a parameter or an import of that name is in scope. Such a call is always the marker, so it would not call the binding.

<!-- file: e0307.stav -->

```stav
struct Root { port: Int = 80 }

fn web(force: Int) -> Part<Root> = part {
  port = force(force)
}

include web(8080)
```

<!-- run: check e0307.stav -->

```text
error[E0307]: `force` here is the priority marker, but a binding `force` is in scope
  ┌─ e0307.stav:4:10
  │
4 │   port = force(force)
  │          ^^^^^
  │
  = help: rename the binding
```

Rename the binding. The binding itself stays usable as a value, so only the call has to change.

### E0308

Two fields of one struct have the same key in the evaluated value. A field without `as` uses its declared name, so `accept: Str` takes the key `accept` as much as `accept: Str as "accept"` does. A `hidden` field takes no key and cannot cause this.

<!-- file: e0308.stav -->

```stav
struct Headers {
  content_type: Str as "accept"
  accept: Str
}

struct Root { headers: Headers = Headers {} }
```

<!-- run: check e0308.stav -->

```text
error[E0308]: `accept` has the key `accept`, which `content_type` has too
  ┌─ e0308.stav:3:3
  │
2 │   content_type: Str as "accept"
  │   ------------ first used here
3 │   accept: Str
  │   ^^^^^^
  │
  = help: give one of the two fields another key
```

Give one of the two fields another key with `as`, or rename it.

### E0309

The key of a field, the string after `as`, interpolates an expression. A key must be known without evaluating anything, because the evaluated struct stores the field under that key. JSON, TOML and YAML use the key. Stav source uses the declared field name.

<!-- file: e0309.stav -->

```stav
struct Root {
  greeting: Str as "hello #{1 + 1}"
}
```

<!-- run: check e0309.stav -->

```text
error[E0309]: the key of `greeting` must be a string without interpolation
  ┌─ e0309.stav:2:20
  │
2 │   greeting: Str as "hello #{1 + 1}"
  │                    ^^^^^^^^^^^^^^^^
  │
  = help: a key is known without evaluating anything
```

Write the key as a plain string literal.

### E0310

Two statements of one body set the same attribute path, in a root whose host asks for unique attributes with [`RootSpec::unique_attributes`](/guide/embedding#what-a-host-can-add), or in a file checked against an interface with the `#! unique-attributes` directive. Elsewhere such statements merge as usual. A body is the top level of a file, or the braces of a block, an `if`, a `for` or a part. Paths are compared as written, so `a.b = 1` and `a { b = 1 }` set the same path, and so do two blocks with the same kind and label. A path with an interpolated key or label is not compared. Contributions from different bodies or files merge as usual.

<!-- file: host.stav -->

```stav
#! interface 1 stav 0.1.0
#! root Root
#! unique-attributes

struct Root {
  name: Str
  tags: List<Str> = []
}
```

<!-- file: e0310.stav -->

```stav
#! host ./host.stav

name = "web"
tags = ["a"]
name = "web"
```

<!-- run: check e0310.stav -->

```text
error[E0310]: `name` is already set in this body
  ┌─ e0310.stav:5:1
  │
3 │ name = "web"
  │ ---- first set here
4 │ tags = ["a"]
5 │ name = "web"
  │ ^^^^
  │
  = help: set it once, or merge the two statements into one
```

Keep one of the statements, or merge them into one, such as one list with every element.

## Types

### E0401

A value does not have the type its position requires. The message names the expected and the found type, or says which operation does not apply. It covers mismatched assignments and arguments, branches of different types, operators applied to the wrong operands, such as `??` after a value that is neither an `Option` nor a `Result`, calls of something that is not a function, field access on a value without fields, builtins given the wrong kind of collection, and a comparison of two capabilities with `==` or `!=`.

<!-- file: e0401.stav -->

```stav
struct Root { port: Int = 80 }

port = "8080"
```

<!-- run: check e0401.stav -->

```text
error[E0401]: expected `Int`, found `Str`
  ┌─ e0401.stav:3:8
  │
3 │ port = "8080"
  │        ^^^^^^
  │
  = help: write `8080`, without quotes
```

Give a value of the expected type. Stav never converts implicitly between `Int` and `Str`, so write `8080` here, or `parseInt(...)` and `toStr(...)` when a conversion is meant.

### E0410

A type contains itself, directly or through lists, sets, maps, options or variant payloads, and has no value that stops the recursion. Under the `config` profile every recursive type is refused, because every value must be a finite tree. Under `script`, a struct or sum type may contain itself through `Option`, `List`, `Set`, `Map` or a variant payload when it has a value that holds no value of itself, such as `none`, `[]`, `{}` or a variant that does not lead back into the cycle. A field or payload field of a recursive type may default only to `none`, `[]` or `{}`, because another default would build a value of the recursive type. A type alias cannot refer to itself under either profile, because an alias is expanded where it is used, as in `type A = List<A>`.

<!-- file: e0410.stav -->

```stav
struct Node { children: List<Node> = [] }

struct Root { tree: Node = {} }
```

<!-- run: check e0410.stav -->

```text
error[E0410]: `Node` contains itself
  ┌─ e0410.stav:1:15
  │
1 │ struct Node { children: List<Node> = [] }
  │               ^^^^^^^^
  │
  = note: cycle: Node -> Node
  = note: the `script` profile allows a recursive type that stops at a value
  = help: values must be finite trees, so refer to other values by label with `Ref<T>`
```

Refer to other values by label instead, with `Ref<T>` and a map of labeled blocks.

### E0411

A type is used as a map key or a set element although it cannot be one. Map keys are `Str` or a sum type whose variants have no payload. Set elements may also be `Bool`, `Int`, `Path`, symbol types and `Ref<T>`. `Float`, collections, structs and sum types with payloads cannot be keys.

<!-- file: e0411.stav -->

```stav
struct Root { weights: Map<Float, Str> = {} }
```

<!-- run: check e0411.stav -->

```text
error[E0411]: `Float` cannot be a map key
  ┌─ e0411.stav:1:28
  │
1 │ struct Root { weights: Map<Float, Str> = {} }
  │                            ^^^^^
  │
  = help: map keys are `Str` or a sum type whose variants have no fields
```

Use a key type, for example the text of the number as a `Str`.

### E0412

A struct field or a variant payload has a function type, a `Part` type or an opaque type, at any depth, or a `Data` value would hold one. A type argument of a generic type has one too, except inside `FnName<F>`. Functions, parts and capabilities are not data and cannot be rendered. An opaque type is the type of a capability a host declares, which a program can only receive, never create.

<!-- file: e0412.stav -->

```stav
struct Root { handler: Fn(Int) -> Int }
```

<!-- run: check e0412.stav -->

```text
error[E0412]: a field cannot hold `Fn(Int) -> Int`
  ┌─ e0412.stav:1:24
  │
1 │ struct Root { handler: Fn(Int) -> Int }
  │                        ^^^^^^^^^^^^^^
  │
  = help: functions, parts and capabilities are not data, so pass them as parameters instead
```

Keep functions and parts in `let` bindings, and pass them to functions as parameters.

<!-- file: e0412-arg.stav -->

```stav
struct Box<T> { v: T }

struct Root { b: Box<Fn(Int) -> Int> }
```

<!-- run: check e0412-arg.stav -->

```text
error[E0412]: a type argument cannot be `Fn(Int) -> Int`
  ┌─ e0412-arg.stav:3:22
  │
3 │ struct Root { b: Box<Fn(Int) -> Int> }
  │                      ^^^^^^^^^^^^^^
  │
  = help: functions, parts and capabilities are not data
```

A type argument is a data type as well, so no instantiation can carry a function, a part or a capability into a value.

### E0413

An `Option` is nested in another `Option`.

<!-- file: e0413.stav -->

```stav
struct Root { name: Option<Option<Str>> }
```

<!-- run: check e0413.stav -->

```text
error[E0413]: options cannot be nested
  ┌─ e0413.stav:1:21
  │
1 │ struct Root { name: Option<Option<Str>> }
  │                     ^^^^^^^^^^^^^^^^^^^
  │
  = help: use a single `Option`
```

Use a single `Option`.

### E0414

`Ref<T>` is used, but the root has no unique target map for `T`. A reference names a labeled block, so the root must have exactly one field of type `Map<Str, T>` with a `block` clause, reachable from the root struct through struct fields. The message says whether there is none or more than one.

<!-- file: e0414.stav -->

```stav
struct Unit { exec: Str }

struct Root {
  first: Ref<Unit>
}
```

<!-- run: check e0414.stav -->

```text
error[E0414]: `Ref<Unit>` has no target map
  ┌─ e0414.stav:4:10
  │
4 │   first: Ref<Unit>
  │          ^^^^^^^^^
  │
  = help: declare exactly one field `Map<Str, Unit>` with a `block` clause reachable from the root struct
```

Declare one field such as `units: Map<Str, Unit> = {} block unit`.

### E0415

A regular expression literal is invalid, either in a `matches(...)` refinement or as the pattern of the `matches` or `captures` builtin. Literal patterns are checked before evaluation. A pattern that is too large is refused too, and the message names the limit: 128 KiB for its text, 500 000 for its written size and 1 MiB for its compiled form.

<!-- file: e0415.stav -->

```stav
struct Root { name: Str where matches(r"[a-z") = "a" }
```

<!-- run: check e0415.stav -->

```text
error[E0415]: invalid regular expression: unclosed character class
  ┌─ e0415.stav:1:39
  │
1 │ struct Root { name: Str where matches(r"[a-z") = "a" }
  │                                       ^^^^^^^
```

Fix the pattern. Remember that `matches` checks the whole string, so anchors are not needed.

### E0420

A symbol word such as `ripgrep:static` or `llvm@19` appears where no symbol type is expected, or where the expected symbol type does not accept symbol words. Symbol types come from the host, and the `stav` command has none.

<!-- file: e0420.stav -->

```stav
struct Root { tool: Str = "" }

tool = ripgrep:static
```

<!-- run: check e0420.stav -->

```text
error[E0420]: the symbol word `ripgrep:static` is only valid where a symbol type is expected
  ┌─ e0420.stav:3:8
  │
3 │ tool = ripgrep:static
  │        ^^^^^^^^^^^^^^
```

Write a string instead, or use the symbol where the host expects its symbol type.

### E0421

A value is interpolated into a string or passed to `toStr`, but its type has no text form. Strings, numbers, booleans, variants without payload, symbols and references can be turned into text. Lists, maps, structs, options and variants with payload cannot.

<!-- file: e0421.stav -->

```stav
struct Root { line: Str = "" }

let ports = [80, 443]

line = "ports: #{ports}"
```

<!-- run: check e0421.stav -->

```text
error[E0421]: cannot interpolate a value of type `List<Int>`
  ┌─ e0421.stav:5:18
  │
5 │ line = "ports: #{ports}"
  │                  ^^^^^
  │
  = help: join the elements with `join(...)`
```

Turn the value into a string first, for example `join(map(ports, fn(p: Int) = toStr(p)), ", ")`.

### E0430

The type of an expression cannot be inferred, because nothing gives it one. This happens for an empty list `[]`, an empty map `{}`, `none` and `fail(...)` when no type is expected, for a parameter of a lambda that has no type where no function type is expected, as in `let f = fn(x) = x`, and for a generic call whose type parameter nothing fixes. A generic struct literal with no expected instantiation is this error too. So is `parseJson` or `parseToml` where nothing says which type the document is read into, and the same builtins in a generic function whose parsed type holds a type parameter, as in `fn mk<T>() -> Result<T, Str> = parseJson("{}")`, because a document is read against one type. A `parseJson`, `parseToml` or `fromData` on the left of `??` takes its type from the right side where nothing is expected, so `let v = fromData(x) ?? {}` is this error at the `{}`.

<!-- file: e0430.stav -->

```stav
struct Root { a: Int = 0 }

let names = []
```

<!-- run: check e0430.stav -->

```text
error[E0430]: cannot infer the type of `[]`
  ┌─ e0430.stav:3:13
  │
3 │ let names = []
  │             ^^
  │
  = help: add an annotation: `let xs: List<Str> = []`
```

Annotate the binding, as in `let names: List<Str> = []`.

<!-- file: e0430-generic.stav -->

```stav
fn make<T>() -> List<T> = []

let xs = make()

struct Root { a: Int = 0 }
```

<!-- run: check e0430-generic.stav -->

```text
error[E0430]: cannot infer the type parameter T of `make`
  ┌─ e0430-generic.stav:3:10
  │
3 │ let xs = make()
  │          ^^^^^^
  │
  = help: annotate the value or pass an argument that fixes it
```

Give the call a value whose type fixes the parameter, or annotate the binding with the instantiated type.

### E0431

An arithmetic operator mixes an `Int` and a `Float`. Stav only converts integer literals to `Float`, never computed integers.

<!-- file: e0431.stav -->

```stav
struct Root { ratio: Float = 0.0 }

let count = 3

ratio = count * 0.5
```

<!-- run: check e0431.stav -->

```text
error[E0431]: cannot mix `Int` and `Float` in arithmetic
  ┌─ e0431.stav:5:15
  │
5 │ ratio = count * 0.5
  │               ^
  │
  = help: convert the `Int` with `toFloat(...)`
```

Convert the integer with `toFloat(count)`.

### E0432

A variant pattern does not fit its variant. Without `..`, a pattern for a variant with payload must mention every payload field. A pattern also cannot give fields to a variant without payload, or match a variant with payload by its bare name.

<!-- file: e0432.stav -->

```stav
type Ready = immediate | check(cmd: Str, interval: Int = 1)

struct Root { a: Int = 0 }

fn interval(r: Ready) -> Int = match r {
  immediate       => 0
  check(interval) => interval
}
```

<!-- run: check e0432.stav -->

```text
error[E0432]: the pattern does not mention the fields `cmd`
  ┌─ e0432.stav:7:3
  │
7 │   check(interval) => interval
  │   ^^^^^^^^^^^^^^^
  │
  = help: add `..` to ignore the other fields
```

Mention every field, or add `..` to ignore the rest, as in `check(interval, ..)`.

### E0433

The alternatives of an or-pattern bind different names, or the same name with different types. Whichever alternative matches, the arm must see the same bindings.

<!-- file: e0433.stav -->

```stav
type Shape = circle(r: Int) | square(side: Int)

struct Root { a: Int = 0 }

fn size(s: Shape) -> Int = match s {
  circle(r) | square(side) => 1
}
```

<!-- run: check e0433.stav -->

```text
error[E0433]: the alternatives of a pattern must bind the same names with the same types
  ┌─ e0433.stav:6:15
  │
6 │   circle(r) | square(side) => 1
  │               ^^^^^^^^^^^^
```

Bind the same names in every alternative, or split the alternatives into separate arms.

### E0434

A `match` does not cover every possible value. The arms without guards must cover every variant of a sum type, both values of `Bool` and `none` of an `Option`. Numbers, strings and collections need a `_` or binding arm. The note lists what is missing. A `match` with so many combinations of payload patterns that checking it would take too long is reported with this code too.

<!-- file: e0434.stav -->

```stav
type Level = debug | info | warn | error

struct Root { a: Bool = false }

fn verbose(l: Level) -> Bool = match l {
  debug => true
  info  => true
}
```

<!-- run: check e0434.stav -->

```text
error[E0434]: non-exhaustive `match` on `Level`
  ┌─ e0434.stav:5:32
  │
5 │ fn verbose(l: Level) -> Bool = match l {
  │                                ^^^^^^^
  │
  = note: missing: `warn`, `error`
  = help: add the missing arms or a `_ => ...` arm
```

Add the missing arms, or a final `_ => ...` arm.

### E0435

A `part { ... }` expression has no expected type, so the struct its body is checked against is unknown.

<!-- file: e0435.stav -->

```stav
struct Root { a: Int = 0 }

let p = part { a = 1 }
```

<!-- run: check e0435.stav -->

```text
error[E0435]: the struct of this `part` is unknown
  ┌─ e0435.stav:3:9
  │
3 │ let p = part { a = 1 }
  │         ^^^^^^^^^^^^^^
  │
  = help: give the binding or the function a type such as `Part<S>`
```

Give the binding or the function a type, as in `let p: Part<Root> = part { a = 1 }`.

### E0436

An attribute path goes through a value that has no attributes. Attribute paths walk through struct fields, options of structs and map keys.

<!-- file: e0436.stav -->

```stav
struct Root { port: Int = 80 }

port.value = 8080
```

<!-- run: check e0436.stav -->

```text
error[E0436]: `port` is a value of type `Int`, which has no attribute `value`
  ┌─ e0436.stav:3:6
  │
3 │ port.value = 8080
  │      ^^^^^
  │
  = help: attribute paths go through struct fields and map keys
```

Shorten the path to the attribute itself.

### E0437

A block needs a label but has none. Blocks that add an entry to a map, through a `block` clause or a map field, are written with a label, as in `server api { ... }`.

<!-- file: e0437.stav -->

```stav
struct Server { port: Int = 80 }

struct Root { servers: Map<Str, Server> = {} block server }

server { port = 8080 }
```

<!-- run: check e0437.stav -->

```text
error[E0437]: the `server` block needs a label
  ┌─ e0437.stav:5:1
  │
5 │ server { port = 8080 }
  │ ^^^^^^
  │
  = help: write `server <label> { ... }`
```

Add a label.

### E0438

A block that fills a struct field has a label. Such a block stands for the field itself, so there is nothing to label.

<!-- file: e0438.stav -->

```stav
struct Tls { port: Int = 443 }

struct Root { tls: Tls = {} }

tls main { port = 8443 }
```

<!-- run: check e0438.stav -->

```text
error[E0438]: the `tls` block takes no label
  ┌─ e0438.stav:5:5
  │
5 │ tls main { port = 8443 }
  │     ^^^^
  │
  = help: write `tls { ... }`
```

Remove the label.

### E0439

The label of a tagged block names no variant of the field's sum type. A tagged block selects a variant by its label and sets its payload fields. When the map of a `block` clause is keyed by a sum type, its labels must name variants too.

<!-- file: e0439.stav -->

```stav
type Build = native(features: List<Str> = []) | script(target: Str = "all")

struct Root { build: Build }

build nativ { features = ["simd"] }
```

<!-- run: check e0439.stav -->

```text
error[E0439]: `nativ` is not a variant of `Build`
  ┌─ e0439.stav:5:7
  │
5 │ build nativ { features = ["simd"] }
  │       ^^^^^
  │
  = help: did you mean `native`?
```

Name one of the variants.

### E0440

A block names neither a field nor a `block` clause of the struct it appears in.

<!-- file: e0440.stav -->

```stav
struct Server { port: Int = 80 }

struct Root { servers: Map<Str, Server> = {} block server }

servre api { port = 8080 }
```

<!-- run: check e0440.stav -->

```text
error[E0440]: `Root` has no block `servre`
  ┌─ e0440.stav:5:1
  │
5 │ servre api { port = 8080 }
  │ ^^^^^^
  │
  = help: did you mean `server` or `servers`?
```

Use one of the block kinds the struct offers. The help lists the closest ones.

### E0441

`default(...)`, `force(...)` or `exact(...)` appears inside an expression. They are priority markers, not functions, and are valid only as the whole right side of an attribute statement.

<!-- file: e0441.stav -->

```stav
struct Root { port: Int = 80 }

port = force(8080) + 1
```

<!-- run: check e0441.stav -->

```text
error[E0441]: `force` is a priority marker, valid only as the whole right side of an attribute
  ┌─ e0441.stav:3:8
  │
3 │ port = force(8080) + 1
  │        ^^^^^^^^^^^
  │
  = help: write `attribute = force(...)`
```

Compute the value first and mark the whole right side, as in `port = force(8081)`.

### E0442

A part is included into a body of a different struct. `include` in a body of struct `S` needs a `Part<S>`.

<!-- file: e0442.stav -->

```stav
struct Server { name: Str }

struct Root { server: Server, port: Int = 80 }

fn tuned() -> Part<Root> = part { port = 8080 }

server {
  name = "web"
  include tuned()
}
```

<!-- run: check e0442.stav -->

```text
error[E0442]: cannot include a `Part<Root>` into a body of `Server`
  ┌─ e0442.stav:9:11
  │
9 │   include tuned()
  │           ^^^^^^^
  │
  = help: include it into a `Root` block, or make it a `Part<Server>`
```

Include the part into a body of its own struct, or change its type.

### E0443

A block alias conflicts with another field's alias or name in the same struct. Field names and block aliases share one namespace, regardless of declaration order or field type. An alias may equal its own field's name, and distinct structs may reuse aliases.

Two fields cannot use the same block alias:

<!-- file: e0443-alias.stav -->

```stav
struct Item { value: Int = 0 }
struct Root {
  left:  Map<Str, Item> = {} block item
  right: Map<Str, Item> = {} block item
}

item demo { value = 1 }
```

<!-- run: check e0443-alias.stav -->

```text
error[E0443]: block name `item` is used by more than one field in `Root`
  ┌─ e0443-alias.stav:4:3
  │
3 │   left:  Map<Str, Item> = {} block item
  │   ---- first field using this name
4 │   right: Map<Str, Item> = {} block item
  │   ^^^^^
  │
  = help: rename the block alias or the conflicting field
```

Rename one alias, or rename the other field if the alias conflicts with its name. Both field declarations are identified in the diagnostic.

### E0444

A call or a type has the wrong arguments: missing or extra arguments, named arguments where only positional ones are allowed, a variant constructed with or without payload when the opposite is needed, type arguments on a type that takes none, a default on a lambda parameter, or an `Fn` type without parameter and return types.

<!-- file: e0444.stav -->

```stav
struct Root { a: Int = 0 }

fn add(x: Int, y: Int) -> Int = x + y

a = add(1)
```

<!-- run: check e0444.stav -->

```text
error[E0444]: `add` is missing the argument `y`
  ┌─ e0444.stav:5:5
  │
5 │ a = add(1)
  │     ^^^^^^
```

Pass the arguments the function or type expects.

### E0445

An `FnName<F>` value names no top-level function of type `F`, or names one that the call API cannot address. A function name is written bare where an `FnName<F>` is expected, and the declared type of the named function must be exactly `F`, with refinements left out. A function of another type, a misspelled name, and a function that no entry file reaches are all this error.

<!-- file: e0445.stav -->

```stav
struct Root { next: FnName<Fn(Int) -> Bool> = decide }

fn decide(n: Str) -> Bool = n == ""
```

<!-- run: check e0445.stav -->

```text
error[E0445]: `decide` is `Fn(Str) -> Bool`, not `Fn(Int) -> Bool`
  ┌─ e0445.stav:1:47
  │
1 │ struct Root { next: FnName<Fn(Int) -> Bool> = decide }
  │                                               ^^^^^^
  │
  = help: name a top-level function of exactly this type
```

Name a function whose declared type is exactly `F`. A function of a module is written `alias.name` through an import alias in scope, and its canonical address is the alias of the first entry file that reaches the module. A function that no entry file reaches has no address. A module member that the module does not declare is [E0302](/reference/error-codes#e0302), reported by the module lookup before this check. When the name is written in a `Value` the host passes in, such as a dynamic call's argument, the same check reports `E0824`.

### E0446

`try` is used where it cannot return: outside any function or lambda, in a lambda without a declared return type, in a parameter default or a part body, on a value that is not the built-in `Result` or an `Option`, or in a function whose return type is not an `Option` or a `Result` with the same error type.

<!-- file: e0446.stav -->

```stav
fn f(r: Result<Int, Str>) -> Int = try r

struct Root { a: Int = 0 }
```

<!-- run: check e0446.stav -->

```text
error[E0446]: `try` on a `Result` needs the enclosing function to return a `Result`
  ┌─ e0446.stav:1:36
  │
1 │ fn f(r: Result<Int, Str>) -> Int = try r
  │                                    ^^^^^
  │
  = help: return `Result<_, E>` with the same error type
```

Return an `Option` for an `Option` operand, or a `Result` with the same error type for a `Result` operand. A lambda that uses `try` declares its return type, and a part body or a parameter default cannot return, so `try` belongs in the function that encloses them.

### E0447

A `block` clause is allowed on a map of structs, a sum type or an `Option` of a sum type. Other field types cannot receive block bodies.

<!-- file: e0447.stav -->

```stav
struct Root { count: Int = 0 block counter }
```

<!-- run: check e0447.stav -->

```text
error[E0447]: a `block` clause needs a map of structs, a sum or an optional sum, not `Int`
  ┌─ e0447.stav:1:15
  │
1 │ struct Root { count: Int = 0 block counter }
  │               ^^^^^
  │
  = help: declare the field as a map of structs, a sum or an optional sum
```

Give the field a type such as `Map<Str, Counter>`, or remove the clause.

### E0448

A name in a `match` pattern is not a variant of the inspected sum type, but it is close to one, so it is most likely a misspelled variant. As a binding it would match every value, and the arms after it would never be reached. The check covers bindings written as a whole pattern or after `field =`, at any depth, for a sum type and for an `Option` of one. A name is close to a variant when a "did you mean" suggestion would offer the variant for it.

<!-- file: e0448.stav -->

```stav
type Level = debug | info | warn

struct Root { verbose: Bool = loud(info) }

fn loud(l: Level) -> Bool = match l {
  debgu => true
}
```

<!-- run: check e0448.stav -->

```text
error[E0448]: `debgu` binds every value
  ┌─ e0448.stav:6:3
  │
6 │   debgu => true
  │   ^^^^^
  │
  = help: did you mean the variant `debug`? Write `_debgu` for a binder that matches every value
```

Write the variant you meant. If the name is meant to bind every value, start it with `_`, as in `_debgu`.

### E0449

`absent` or `remove(...)` appears where it cannot contribute. `absent` deletes an entry of a map, so it is valid only as the value of a map entry: the whole right side of an attribute statement whose path ends in a map key, or the value of an entry of a map literal. `remove(...)` removes the elements of a list or a set, so it is valid only as the whole right side of an attribute of type `List<T>` or `Set<T>`. The value of `exact(...)` is whole, so it cannot hold an `absent` entry either.

<!-- file: e0449.stav -->

```stav
struct Service { exec: Str = "/bin/true" }
struct Root {
  services: Map<Str, Service> = {} block service
  exec:     Str = "/bin/sh"
}

let gone = absent

exec = absent
exec = remove("/bin/true")
```

<!-- run: check e0449.stav -->

```text
error[E0449]: `absent` deletes an entry of a map, so it is valid only as the value of a map entry
  ┌─ e0449.stav:7:12
  │
7 │ let gone = absent
  │            ^^^^^^
  │
  = help: write `services.web = absent`, or give an entry of a map literal the value `absent`

error[E0449]: `absent` deletes an entry of a map, so it is valid only as the value of a map entry
  ┌─ e0449.stav:9:8
  │
9 │ exec = absent
  │        ^^^^^^
  │
  = help: write `services.web = absent`, or give an entry of a map literal the value `absent`

error[E0449]: `remove(...)` removes elements from a list or a set, but this attribute has the type `Str`
   ┌─ e0449.stav:10:8
   │
10 │ exec = remove("/bin/true")
   │        ^^^^^^^^^^^^^^^^^^^
   │
   = help: `remove(...)` is valid only for an attribute of type `List<T>` or `Set<T>`
```

To delete a map entry, write its path, as in `services.web = absent`. To remove list elements, give the element in the type of the list, as in `ports = remove(80)`.

### E0450

A symbol literal, a word or a string, is not one of the values of its symbol type, and the host says that the values it lists are all there are. A host does so for a closed set, such as categories or the people who may maintain something, with `complete` on its [symbol type](/guide/embedding#what-a-host-can-add), and an interface marks it with `complete` on the `#! symbol` line. The check needs no evaluation, so `stav check` and the editor report it too. A value that is computed, such as one passed to the type's constructor, is checked when it is evaluated and is [E0613](#e0613) instead.

<!-- file: host.stav -->

```stav
#! interface 1 stav 0.1.0
#! root Root
#! symbol Category category words strings complete
#! values Category Game Utility

struct Root {
  category: Set<Category> = []
}
```

<!-- file: e0450.stav -->

```stav
#! host ./host.stav

category = [Utility, Utilty]
```

<!-- run: check e0450.stav -->

```text
error[E0450]: `Utilty` is not one of the values of `Category`
  ┌─ e0450.stav:3:22
  │
3 │ category = [Utility, Utilty]
  │                      ^^^^^^
  │
  = help: did you mean `Utility`?
```

Write one of the values that the host lists.

## Merging

These are reported after evaluation, when the contributions of every file are merged. [Merging rules](/reference/merging) explains the rules behind them.

### E0501

Two or more contributions give different values to the same attribute at the same priority. For scalars, the contributions with the highest priority must agree. Every winner is listed with its priority. At an `Option` path, a deferred winner that returns `none` conflicts with a present winner of the same priority. This includes optional scalars, lists and sets. If every deferred winner returns `none`, the result is `none`; otherwise all present winners merge as the inner type. A literal `none` beside a deferred winner of the same priority conflicts before that deferred expression is evaluated.

<!-- file: e0501.stav -->

```stav
struct Root { port: Int = 80 }

port = 8080
port = 9090
```

<!-- run: eval e0501.stav -->

```text
error[E0501]: conflicting values for `port`
  ┌─ e0501.stav:3:8
  │
3 │ port = 8080
  │        ^^^^
  │        │
  │        8080 (plain)
4 │ port = 9090
  │        ---- 9090 (plain)
  │
  = help: keep one of them, or mark the one that should win with `force(...)`
```

Keep one of the values, or mark the one that should win with `force(...)`, or the others with `default(...)`. The help names a priority only when each value is the whole right side of an attribute and giving it to one of them settles the conflict. Two `default(...)` values conflict only when neither comes from a body that includes the body of the other, because a part's defaults override those of the parts it includes ([defaults through `include`](/reference/merging#defaults-through-include)).

A nullary tagged selection is a present scalar winner at plain priority. It also conflicts with a deferred `none` of the same priority:

<!-- file: e0501-optional-selection.stav -->

```stav
type Level = info | warn
struct Root { x: Int = 0, level: Option<Level> }

fn pick(x: Int) -> Option<Level> = none

level = pick(self.x)
level warn { }
```

<!-- run: eval e0501-optional-selection.stav -->

```text
error[E0501]: conflicting values for `level`
  ┌─ e0501-optional-selection.stav:6:9
  │
6 │ level = pick(self.x)
  │         ^^^^^^^^^^^^
  │         │
  │         none (plain)
7 │ level warn { }
  │ -------------- warn (plain)
  │
  = help: keep one of them
```

### E0502

Tagged blocks of the same priority select different variants of a sum type that has at least one payload variant. If every variant is nullary, tagged selections merge as scalars and report [E0501](#e0501) instead.

<!-- file: e0502.stav -->

```stav
type Build = native(features: List<Str> = []) | script(target: Str = "all")

struct Root { build: Build }

build native { }
build script { }
```

<!-- run: eval e0502.stav -->

```text
error[E0502]: tagged blocks select different variants of `build`
  ┌─ e0502.stav:5:1
  │
5 │ build native { }
  │ ^^^^^^^^^^^^^^^^
  │ │
  │ `native` (plain)
6 │ build script { }
  │ ---------------- `script` (plain)
  │
  = help: keep the blocks of one variant, or select the variant with `force(...)`
```

Keep the blocks of one variant, or select the variant with a higher priority, as in `build = force(script(target = "all"))`.

### E0503

`Data` contributions of the same priority have different shapes, for example a map and a list. Maps merge per key and lists concatenate, but a map and a list cannot merge.

<!-- file: e0503.stav -->

```stav
struct Root { settings: Data = none }

settings = { port = 80 }
settings = ["a", "b"]
```

<!-- run: eval e0503.stav -->

```text
error[E0503]: `Data` values of different shapes for `settings`
  ┌─ e0503.stav:3:12
  │
3 │ settings = { port = 80 }
  │            ^^^^^^^^^^^^^
  │            │
  │            a map (plain)
4 │ settings = ["a", "b"]
  │            ---------- a list (plain)
  │
  = help: keep one of them, or mark the one that should win with `force(...)`
```

Keep one of them, or give one a higher priority than the others, as the help says. Two values marked with `exact(...)` have no higher priority left, so one of them has to go.

### E0504

A late whole value at a map, struct, payload sum or `Data` path may coexist only with strictly higher priority competing contributions at or below that path. An equal or lower priority competitor reports this error, citing both sources. This also applies to an `Option` of one of these types. The check excludes **every declared default**, including parts of a default literal belonging to a field above the path, and a `none` contribution at the option's own path. Declared defaults are fallbacks rather than rivals, and option presence decides `none` separately. The check examines static contributions before any deferred value runs. Values produced later cannot introduce this error.

For these types, two statement whole values at the same path report E0504 whatever their priorities. Each is a statement contribution that would need to precede the other. A declared whole default beside a statement whole value is accepted instead. For example, a declared late map default and a higher statement whole map both contribute, retaining the lower map's keys that the higher map lacks.

A nullary sum has no payload variants and merges as a scalar. E0504 never applies to it, including inside an `Option`. Equal-priority deferred winners run and must agree, otherwise they report E0501. An optional deferred `none` beside a present winner also reports E0501. A sum with any payload variant still follows E0504, even when a contribution produces a nullary variant.

Struct and map literals at statically typed struct or map paths split into per-field or per-key contributions instead. A literal assigned to `Data` remains one whole value, so the same restriction applies when it reads `self`.

<!-- file: e0504.stav -->

```stav
struct Root { version: Int = 1, settings: Map<Str, Int> }

fn settings_for(version: Int) -> Map<Str, Int> = { version = version }

settings       = settings_for(self.version)
settings.extra = 2
```

<!-- run: eval e0504.stav -->

```text
error[E0504]: a late whole value for `settings` has other contributions at equal or lower priority
  ┌─ e0504.stav:5:18
  │
5 │ settings       = settings_for(self.version)
  │                  ^^^^^^^^^^^^^^^^^^^^^^^^^^
  │                  │
  │                  a value that reads `self` (plain)
6 │ settings.extra = 2
  │                  - 2 (plain)
  │
  = help: remove the other contributions, raise their priority, or compute the whole value without `self`
```

For a sum, a tagged block contributes a variant selection at the sum's path and attributes below it. A selection of the same or a lower priority reports E0504 regardless of the variant the late value would produce. A strictly higher priority tagged-block selection does not suppress the late whole value. A matching variant keeps the whole value's payload beneath the higher contributions. A different variant discards that payload and uses declared-default fallbacks for the newly selected instance. A higher whole attribute contribution of a sum replaces the lower whole value instead.

<!-- file: e0504-sum.stav -->

```stav
type Build =
  | native(features: List<Str> = [])
  | script(target: Str = "all")

struct Root { flag: Bool = false, zero: Int = 0, build: Build }

build native { features = ["#{1 / self.zero}"] }
build = force(if self.flag { script() } else { native() })
```

<!-- run: eval e0504-sum.stav -->

```text
error[E0504]: a late whole value for `build` has other contributions at equal or lower priority
  ┌─ e0504-sum.stav:8:15
  │
7 │ build native { features = ["#{1 / self.zero}"] }
  │ ------------------------------------------------
  │ │                         │
  │ │                         a value that reads `self` (plain)
  │ `native` (plain)
8 │ build = force(if self.flag { script() } else { native() })
  │               ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
  │               │
  │               a value that reads `self` (force)
  │
  = help: remove the other contributions, raise their priority, or compute the whole value without `self`
```

This reports E0504 for either value of `flag`, before either deferred expression runs.

Remove the competing contributions, give them strictly higher priority, or compute the whole value without `self`. A higher contribution wins at its own path regardless of the keys the whole produces. A higher late whole struct, sum, `Data` or `Option` replaces lower whole values throughout its path, even when it returns `none` or another variant. A higher whole map replaces lower values only under its own keys. Whole values supply the remaining paths in priority order. Where no whole value supplies an instance created by a higher contribution, declared defaults fill what remains, at every depth. A late whole struct preserves fields its constructor computed from defaults. An eager struct assignment instead contributes only explicitly given fields and fills omitted defaults again after merging.

A whole struct need not run if higher contributions cover every field recursively. A late whole map always runs, and layered maps retain keys that higher maps omit. A tagged-block selection does not cover a sum field, but a higher whole attribute contribution of a sum does. [Merging rules](/reference/merging#late-whole-values) explains coverage and fallback behavior in full. Map keys still cannot read `self`, as explained under [E0606](#e0606).

## Evaluation

These are reported while the program is evaluated, or while `self` is resolved after merging. Evaluation stops at the first of them. Recursion is rejected during checking. The `self` dependencies of every contribution the merge may evaluate are checked per block instance after merging, before resolving late values. This includes uncovered lower whole values and potential declared-default fallbacks.

### E0600

An internal error: the checker accepted a program that the evaluator cannot evaluate. This is a bug in Stav. Please report it together with the program.

### E0601

Integer arithmetic overflows the range of `Int`. This includes `abs` of the smallest `Int` and `toInt` of a float that does not fit.

<!-- file: e0601.stav -->

```stav
struct Root { big: Int = 0 }

big = 9223372036854775807 + 1
```

<!-- run: eval e0601.stav -->

```text
error[E0601]: integer overflow in `9223372036854775807 + 1`
  ┌─ e0601.stav:3:27
  │
3 │ big = 9223372036854775807 + 1
  │                           ^
```

Keep the numbers within the 64-bit range.

### E0602

A float operation produces a value that is not finite: an infinity or a value that is not a number.

<!-- file: e0602.stav -->

```stav
struct Root { huge: Float = 0.0 }

huge = 1.0e308 * 10.0
```

<!-- run: eval e0602.stav -->

```text
error[E0602]: the result is not a finite number
  ┌─ e0602.stav:3:16
  │
3 │ huge = 1.0e308 * 10.0
  │                ^
```

Keep the numbers finite.

### E0603

An integer is divided by zero, with `/` or `%`.

<!-- file: e0603.stav -->

```stav
struct Root { share: Int = 0 }

let workers = 0

share = 100 / workers
```

<!-- run: eval e0603.stav -->

```text
error[E0603]: division by zero
  ┌─ e0603.stav:5:13
  │
5 │ share = 100 / workers
  │             ^
```

Check the divisor before dividing, for example with `if workers == 0 { 0 } else { 100 / workers }`.

### E0604

An index is out of range for a list, a map has no entry for a key, the bounds of a slice are outside `0 <= start <= end <= len`, or a computed map key names no variant of the map's sum key type.

<!-- file: e0604.stav -->

```stav
struct Root { third: Int = 0 }

let ports = [80, 443]

third = ports[2]
```

<!-- run: eval e0604.stav -->

```text
error[E0604]: index 2 is out of range for a list of 2 elements
  ┌─ e0604.stav:5:9
  │
5 │ third = ports[2]
  │         ^^^^^^^^
```

Use `get(ports, 2)`, which returns an `Option`, and give a fallback with `??`. A slice reports the same code for bounds that do not satisfy `0 <= start <= end <= len`.

### E0605

A map comprehension produces the same key twice, or one map literal contains duplicate computed keys, such as equal interpolated keys. The literal rule applies whether its values read `self` or not. The diagnostic points to the second key. Repeating a key across separate contributions is allowed and follows the normal merge rules.

<!-- file: e0605.stav -->

```stav
struct Root { by_name: Map<Str, Int> = {} }

let names = ["web", "api", "web"]

by_name = {for n in names -> n = len(n)}
```

<!-- run: eval e0605.stav -->

```text
error[E0605]: the comprehension produces the key `web` more than once
  ┌─ e0605.stav:5:30
  │
5 │ by_name = {for n in names -> n = len(n)}
  │                              ^
```

Make the keys unique, for example with `unique(names)`.

An interpolated key can collide with a later key in the same literal:

<!-- file: e0605-literal.stav -->

```stav
struct Root { n: Int = 1, values: Map<Str, Int> }
let key = "a"
values = { "#{key}" = self.n, a = self.n }
```

<!-- run: eval e0605-literal.stav -->

```text
error[E0605]: the key `a` is given more than once
  ┌─ e0605-literal.stav:3:31
  │
3 │ values = { "#{key}" = self.n, a = self.n }
  │                               ^
```

### E0606

`self` is read where it cannot be used. `self` is resolved after merging, so it cannot decide which contributions exist. It is not allowed in the condition of `if`, the collection of `for`, block labels, map-literal keys, `include` expressions, function bodies, lambdas, parameter defaults and sum payload defaults. This includes a read inside a key's interpolation, a function argument, or an expression-local `let`. A binding that reads `self` cannot be used there either, and cannot be used from the body of another block. Map-literal values may read `self`. This rule applies to every map literal key, including literals inside lists, function arguments and `Data` values. The map-key diagnostic suggests "compute the key without `self`".

<!-- file: e0606.stav -->

```stav
struct Root { version: Str = "1", beta: Bool = false }

if self.version == "2" {
  beta = true
}
```

<!-- run: check e0606.stav -->

```text
error[E0606]: `self` cannot be used in an `if` condition
  ┌─ e0606.stav:3:4
  │
3 │ if self.version == "2" {
  │    ^^^^^^^^^^^^
  │
  = help: pass the value as a parameter instead
```

Compute the condition from values that are known without merging, such as a `let` binding with a constant value.

### E0607

The `self` dependencies of one block instance form a cycle, so a value could depend on itself. This error is reported during evaluation after merging, before resolving late values. The graph contains the dependencies of every contribution the merge may evaluate, including lower whole values whose paths are not covered by higher contributions, and the edges of declared defaults that might fill higher-created instances under a late whole value. Outside every late whole value, declared defaults retain their edges whenever they may run, including ordinary winners and lower whole map defaults. Two ordinary defaults such as `a = self.b` and `b = self.a` therefore form a cycle without any statement contributions. These fallback edges are added at every depth, including through struct fields and struct-typed payload fields, whether or not the defaults end up used. This conservative check can reject a cycle involving an unused default, because the graph must be acyclic before the whole value runs. Direct struct fields that the whole always supplies do not take their defaults and add no fallback edges. Other losing contributions add no dependency, and different instances of the same struct have separate graphs. A body-local cycle produces only the provisional warning [W0607](#w0607) during checking because an overlay can still break it.

Computed map keys in declared defaults are never evaluated by this check, and no node is created for the unknown key. The `self` reads written in each entry's value contribute edges at the map field. Struct instances the entry creates get placeholder paths `P.m.#i`, numbered from zero among the computed entries of that literal. Whenever the literal's edges participate, these instances get the same per-child literal and declared-default nodes, containment edges and dependencies as at a literal key, recursively. Cycles among those defaults report static E0607 citing their dependency edges, whether or not a late whole value lies above them, regardless of its result or the eventual key. A literal key can therefore accept a program that the computed-key approximation rejects. The [self guide](/guide/self#computed-keys-in-declared-defaults) shows both kinds of cycle.

The same code also reports a cycle met while building an opaque expression-built struct value, for example inside a list or a function body. Such values retain a separate construction-time guard and are not inspected by the merged-instance graph. A default reads that value's own fields, and reading a field whose default is still running stops evaluation with E0607 citing the struct. Given fields can break such a cycle, so these defaults are not rejected merely because their declaration is cyclic. Each omitted default is computed at most once per construction, and every field is complete before the value is returned. The [self guide](/guide/self#defaults-in-constructed-values) shows both outcomes.

<!-- file: e0607.stav -->

```stav
struct Package {
  version: Str
  tag:     Str
}

struct Root { package: Package }

package {
  version = "#{self.tag}"
  tag     = "v#{self.version}"
}
```

<!-- run: eval e0607.stav -->

```text
warning[W0607]: `self` dependencies form a cycle unless something overrides them
   ┌─ e0607.stav:9:13
   │
 9 │   version = "#{self.tag}"
   │             ^^^^^^^^^^^^^
   │             │
   │             `Package.version` reads `Package.tag`
10 │   tag     = "v#{self.version}"
   │             ------------------ `Package.tag` reads `Package.version`
   │
   = note: cycle: Package.version -> Package.tag -> Package.version
   = help: set one of the attributes without `self` at a higher priority

error[E0607]: `self` dependencies form a cycle
   ┌─ e0607.stav:9:13
   │
 9 │   version = "#{self.tag}"
   │             ^^^^^^^^^^^^^
   │             │
   │             `package.version` reads `package.tag`
10 │   tag     = "v#{self.version}"
   │             ------------------ `package.tag` reads `package.version`
   │
   = note: cycle: package.version -> package.tag -> package.version
```

Break the cycle by setting one of the attributes without `self`, using `force(...)` to override a cyclic contribution if needed. [Late-bound self](/guide/self) explains how the graph is built.

### E0608

The program called `fail(...)`. The message is the text passed to `fail`.

<!-- file: e0608.stav -->

```stav
struct Root { port: Int = 0 }

let env = "staging"

port = if env == "prod" { 443 } else { fail("unknown environment #{env}") }
```

<!-- run: eval e0608.stav -->

```text
error[E0608]: evaluation failed: unknown environment staging
  ┌─ e0608.stav:5:40
  │
5 │ port = if env == "prod" { 443 } else { fail("unknown environment #{env}") }
  │                                        ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
```

Change the configuration so that the failing branch is not taken.

### E0609

A regular expression computed during evaluation is invalid. Literal patterns are checked earlier and report [E0415](#e0415). The same limits on the size of a pattern hold here, and the message names the one that the pattern crosses.

<!-- file: e0609.stav -->

```stav
struct Root { ok: Bool = false }

let pattern = "[a-"

ok = matches("abc", pattern)
```

<!-- run: eval e0609.stav -->

```text
error[E0609]: `[a-` is not a valid regular expression
  ┌─ e0609.stav:5:21
  │
5 │ ok = matches("abc", pattern)
  │                     ^^^^^^^
```

Fix the pattern.

### E0610

A function calls itself, directly or through other functions. Passing a function to itself as a value counts as a call. Under the `config` profile evaluation must terminate, so functions cannot recurse. The `script` profile allows recursion between named functions, and its termination relies on the step and depth limits instead. A cycle that holds a top-level `let`, a struct field default, a sum payload default or a type alias is refused under either profile, and the diagnostic carries the imports that reached the function.

<!-- file: e0610.stav -->

```stav
struct Root { a: Int = fact(5) }

fn fact(n: Int) -> Int = if n == 0 { 1 } else { n * fact(n - 1) }
```

<!-- run: check e0610.stav -->

```text
error[E0610]: `fact` calls itself
  ┌─ e0610.stav:3:53
  │
3 │ fn fact(n: Int) -> Int = if n == 0 { 1 } else { n * fact(n - 1) }
  │                                                     ^^^^
  │
  = note: cycle: `fact` -> `fact`
  = note: evaluation must terminate, so functions cannot recurse
  = note: the `script` profile allows recursion between functions
  = help: iterate with `fold` over `range(...)`, for example `fold(range(1, n + 1), 1, fn(acc: Int, i: Int) = acc * i)`
```

Iterate over a finite collection instead, as the help shows with `fold` over `range(...)`.

### E0611

Evaluation needs more steps than its step limit allows. The default step limit is 50 000 000. `stav eval --fuel` sets another one.

<!-- file: e0611.stav -->

```stav
struct Root { total: Int = 0 }

total = fold(range(0, 1000), 0, fn(acc: Int, i: Int) = acc + i)
```

<!-- run: eval --fuel 1000 e0611.stav -->

```text
error[E0611]: evaluation needs more than 1000 steps
  ┌─ e0611.stav:3:14
  │
3 │ total = fold(range(0, 1000), 0, fn(acc: Int, i: Int) = acc + i)
  │              ^^^^^^^^^^^^^^
  │
  = help: make the computation smaller, or raise the step limit
```

Make the computation smaller, or raise the limit with `--fuel`.

### E0612

A value grows larger than a size limit. One string may hold 16 MiB, one collection 10 000 000 elements, and all values built together 512 MiB.

<!-- file: e0612.stav -->

```stav
struct Root { count: Int = 0 }

count = len(range(0, 20000000))
```

<!-- run: eval e0612.stav -->

```text
error[E0612]: a collection has more than 10000000 elements
  ┌─ e0612.stav:3:13
  │
3 │ count = len(range(0, 20000000))
  │             ^^^^^^^^^^^^^^^^^^
  │
  = help: make the value smaller, or raise the size limits
```

Make the value smaller. A host can raise the limits through `Limits`.

### E0613

A host's symbol type rejects the text of a symbol, for example a package name with a space in it, or a computed text that is not among the values of a type whose values are complete. The message includes the host's reason. The `stav` command has no symbol types, so only programs that a host evaluates can report this.

Write the symbol in a form the host accepts.

### E0614

A host evaluated the program with a value for a host module declaration, and the value cannot be used. Either it names a module that the host does not provide, or a name that is no top-level `let` with a type annotation in a host module the program imports, or it does not fit the annotated type. A value does not fit when it is a string where an `Int` is declared, a variant name the sum type does not have, or a struct that leaves out a required field. A struct may leave out a field with a default or an `Option` type, as a struct literal may. Values for a host module that the program does not import are ignored. The `stav` command supplies no host values, so only programs that a host evaluates can report this.

The host gives values only for annotated declarations, in the shape of their types.

### E0615

A host function panicked. Evaluation catches the panic and stops the call with this code, and the host process keeps running. A host built with `panic = "abort"` cannot catch it, and the panic aborts the process as any Rust panic does. The `stav` command registers no host functions, so only programs that a host evaluates can report this.

Fix what the host function does, or report the panic to whoever wrote it.

### E0616

The host cancelled a check, an evaluation or a call, or the deadline it gave has passed. An evaluation and a call look at the token and the deadline between their steps, while one long regular expression matches, and again when a host function returns, so a token tripped while no host function runs stops them within a step. A check looks at them while it loads, parses and checks, and then reports this error alone and without a file. A host function that blocks polls `CallCx::cancelled` or `CallCx::deadline` itself and returns an error of its own, so that it stops as soon as it polls. Neither is a limit: the step, size and depth limits are deterministic, and a deadline and a cancellation are not. The `stav` command passes neither, so only a host reports this.

Give the work a later deadline, or less to do.

### E0617

Evaluation nests calls or values deeper than the depth limit allows. The limit is 1000 by default, and `Limits.depth` sets it. Calls and expressions count one level each, and so does every collection that holds another. A value built deeper than the limit stops the evaluation where it is built, and so does a `Data` value that the host supplies. An attribute path longer than the limit is reported too.

Stav grows the stack of its own walks, so the limit describes the shape of a program rather than the stack of the host's thread. A platform whose stack cannot grow clamps the limit to 384. Dropping a value that Stav returned is the host's own work: a host that drops such a value on a small stack calls `Value::drop_deep`, and Stav drops its own values without growing the stack.

Flatten the chain of calls or the value, or raise the depth limit. The `stav` command uses the default, so a program it evaluates can only flatten its work.

### E0618

A host function stopped the call: it returned an error, or a value that does not fit the type the program reads it as. The message carries the host's own reason. The `stav` command registers no host functions, so only programs that a host evaluates can report this.

Handle the condition the host reported, or fix the host function.

### E0619

An evaluation needs the value of a field that the host leaves opaque. A host marks fields opaque when it evaluates a root before it knows their types, and then evaluates only the attributes it selects. What the root writes for an opaque field is not checked, and neither is any right-hand side, `let` value, function body, default or statement head that reads one, or that builds a value of a struct holding one. The evaluation stops when a selected attribute needs an opaque field, through `self`, through its contributions or by containing it, or when it runs an unchecked function, default or statement. A data document that sets or lacks an opaque field is refused at that place, and so is an expression that an application checks and that reads one. A statement runs in every evaluation, whichever attributes are selected. The message names the selected attribute and the opaque field, and the labels show where the field is read. The `stav` command leaves no field opaque, so only programs that a host evaluates can report this.

Compute the selected attribute without the opaque field, or move what reads the field into an attribute that the host does not select.

### E0620

The argument to `toJson` contains `Bytes`, which has no JSON representation in Stav. The argument fits `Data`, so the error occurs during evaluation. The diagnostic identifies the path to the bytes. If the bytes represent UTF-8 text, use `decodeUtf8` and handle its `Result` before passing the text to `toJson`.

<!-- file: e0620.stav -->

```stav
struct Root { report: Str = toJson({ files = [{ body = b"abc" }] }) }
```

<!-- run: eval e0620.stav -->

```text
error[E0620]: `files.0.body`: cannot render Bytes in JSON, TOML or YAML
  ┌─ e0620.stav:1:36
  │
1 │ struct Root { report: Str = toJson({ files = [{ body = b"abc" }] }) }
  │                                    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
```

## Files, imports and roots

### E0701

A file or module cannot be found or read: an imported or included file that does not exist, a `std/` module the host does not serve, a module that is missing from a namespace of host modules, or a module that an imported package does not have.

<!-- file: e0701.stav -->

```stav
import "./missing.stav" as missing

struct Root { a: Int = 0 }
```

<!-- run: check e0701.stav -->

```text
error[E0701]: `missing.stav` does not exist
  ┌─ e0701.stav:1:8
  │
1 │ import "./missing.stav" as missing
  │        ^^^^^^^^^^^^^^^^
```

Fix the path, or create the file. The `stav` command serves `std/` modules only with `--std <DIR>`.

### E0702

A path leaves its import root. Imports, part files, path literals and the text of `path(...)` are resolved relative to the file that contains them, and the result must stay inside the import root. The `stav` command uses the directory of the entry file, or the one `--root-dir` names. A file that leaves the root through a symbolic link, and an entry file outside every import root, are reported too. The relative imports and part files of an imported package stay inside that package, and a path literal in a package is refused because a package has no import root.

<!-- file: e0702.stav -->

```stav
struct Root { patch: Path }

patch = ../outside.patch
```

<!-- run: check e0702.stav -->

```text
error[E0702]: the path `../outside.patch` leaves its import root
  ┌─ e0702.stav:3:9
  │
3 │ patch = ../outside.patch
  │         ^^^^^^^^^^^^^^^^
```

Move the file inside the import root, or widen the root with `--root-dir`.

### E0703

Imports or part file includes form a cycle. The note shows the cycle.

`e0703.stav`:

<!-- file: e0703.stav -->

```stav
struct Root { a: Int = 0 }

include "./e0703-part.stav"
```

`e0703-part.stav`:

<!-- file: e0703-part.stav -->

```stav
a = 1

include "./e0703-part.stav"
```

<!-- run: check e0703.stav -->

```text
error[E0703]: `e0703-part.stav` imports or includes itself
  ┌─ e0703-part.stav:3:1
  │
3 │ include "./e0703-part.stav"
  │ ^^^^^^^^^^^^^^^^^^^^^^^^^^^
  │
  = note: cycle: e0703-part.stav -> e0703-part.stav
```

Remove one of the imports or includes in the cycle. Shared declarations belong in a library that both files import.

### E0704

An import or include path has a form Stav does not support. Relative paths start with `./` or `../` and end in `.stav`. The filenames `stav.pkg.stav`, `stav.pkg`, `stav.lock.stav` and `stav.lock` are reserved for package documents. `std/<name>` names a standard module, `<namespace>/<module>` a host module and `pkg/<name>` or `pkg/<name>/<module>` a package that the importing file's manifest declares as a dependency. Absolute paths and URLs are not supported, and sources that the host passes in directly cannot use relative paths. A package imports a host module only when the host allows it with `Packages::allow_host_module`.

<!-- file: e0704.stav -->

```stav
import "./lib" as lib

struct Root { a: Int = 0 }
```

<!-- run: check e0704.stav -->

```text
error[E0704]: the relative import path `./lib` does not end in `.stav`
  ┌─ e0704.stav:1:8
  │
1 │ import "./lib" as lib
  │        ^^^^^^^
  │
  = help: write `./lib.stav` if it names a program module
```

Use a relative path to a `.stav` program module. Package manifests cannot be imported.

### E0705

A path names something that is not a regular file, such as a directory.

Point the import or include at a `.stav` file.

### E0706

A source file is larger than the limit of the host, which is 4 MiB unless the host sets another one. The message names the limit in force. The limit keeps a file from somebody else from filling the memory.

Split the file into smaller files. A program that embeds Stav and trusts its files can [raise the limit](/guide/embedding#the-size-of-a-source-file), and `stav check` and `stav eval` take it from `--max-source-size`. Nothing raises the limit of 4 MiB for the files of a package, a package manifest and a lock.

### E0707

A prelude file imports a module. Prelude files are passed in by a host and must stand on their own.

Declare what the prelude needs in the prelude itself.

### E0708

A host lists the same entry file more than once, possibly through two different paths to the same file.

List every entry file once.

### E0709

`path(...)` does not name a path, or a function is called `path`. The constructor takes one plain string literal: a single-line string without interpolation, so that the path is fixed when the file is checked. The text must not be empty, start with `/` or contain a control character. A call of the bare name `path` always builds a path, so a top-level function cannot have that name.

`e0709.stav`:

<!-- file: e0709.stav -->

```stav
struct Root { patch: Path = ./none }

let name = "./a.patch"

patch = path(name)
```

<!-- run: check e0709.stav -->

```text
error[E0709]: `path(...)` takes one plain string literal, found an expression
  ┌─ e0709.stav:5:14
  │
5 │ patch = path(name)
  │              ^^^^
  │
  = help: write the path as written, as in `path("./src/a.txt")`
```

Write the path as a literal. A path that a program computes is a `Str`, not a `Path`, because Stav never reads a path whose text it has not seen when the file is checked.

### E0710

The root struct does not exist, or a host asks a library root for a value, which it does not have. The `stav` command looks for a struct named `Root` in the entry file, or the struct `--root` names.

<!-- file: e0710.stav -->

```stav
struct Config { port: Int = 80 }
```

<!-- run: check e0710.stav -->

```text
error[E0710]: there is no root struct `Root`
  ┌─ e0710.stav:1:1
  │
1 │ struct Config { port: Int = 80 }
  │ ^
  │
  = help: declare `struct Root { ... }` in the entry file
```

Declare `struct Root { ... }`, or pass `--root Config`.

### E0720

Two packages depend on one name with different URLs, and the root manifest has no entry for that name. Types keep their identity across imports, so one name resolves to one package in a program; the root manifest settles the conflict.

<!-- file: docs/stav.pkg.stav -->

```stav
name = "docs"
version = "1.0.0"

deps.markdown.url = "https://example.com/markdown-3.tar.gz"
```

The manifest above is the package `docs`, which depends on `markdown`. When another package depends on `markdown` with another URL, such as `https://example.com/markdown-2.tar.gz`, `stav fetch` reports both URLs and names every package that declares it, once every package was fetched. Add the name to the root manifest with the URL it should use:

<!-- file: stav.pkg.stav -->

```stav
name = "site"
version = "1.0.0"

deps.docs.url = "https://example.com/docs-1.tar.gz"

deps.markdown.url = "https://example.com/markdown-3.tar.gz"
```

### E0721

A package that `stav.lock.stav` records is not in the cache, or its directory in the cache has no `stav.pkg.stav`. For an archive dependency, the lock records the tree hash that identifies its files in the cache.

<!-- file: stav.pkg.stav -->

```stav
name = "root"
version = "1.0.0"

deps.a.url = "https://example.com/a.tar.gz"
```

With the lock in place and no `a` in the cache, `stav check` reports the missing package. Run `stav fetch` to download the locked tree. If its cached directory exists but both manifest names are missing, remove that directory as the help suggests and run `stav fetch` again.

If the cached package has only the legacy manifest `stav.pkg`, use a package archive containing `stav.pkg.stav`. Once it is available, run `stav fetch --update a` to record the new tree hash. The rename changes the hash even when the archive URL and package version stay the same.

### E0722

An archive that `stav fetch` downloaded does not have the tree hash the lock records: the files at the URL changed after the lock was written, so the lock no longer describes them.

<!-- file: stav.pkg.stav -->

```stav
name = "root"
version = "1.0.0"

deps.a.url = "https://example.com/a.tar.gz"
```

With the lock in place, `stav fetch` downloads only the archives missing from the cache and checks each one against its locked hash. A tree that differs stops the fetch and leaves the lock and the cache unchanged. Run `stav fetch --update a` to accept the new archive and record its hash.

### E0723

A program check reports `E0723` when it cannot load the package lock `stav.lock.stav`. If it is missing, run `stav fetch` to create it or convert a legacy JSON `stav.lock`. If it cannot be read, verify the stored filename and restore a readable file. If its contents are invalid, run `stav check stav.lock.stav` for the source diagnostic, then correct the lock or restore a valid copy. A program check uses the current lock even when the legacy file also exists.

Both lock formats require format 1, unique package names and a string version for each entry. Each package records either a path or a URL with a hash beginning with `b3:` followed by 64 lowercase hexadecimal digits. A current lock accepts literal data only. For an unsupported format, use a compatible Stav binary or restore a lock it can read.

A program check also reports `E0723` if a dependency is missing from the lock, the recorded location differs from its declaration, or the lock has an entry that no manifest declares.

<!-- file: stav.pkg.stav -->

```stav
name = "root"
version = "1.0.0"

deps.a.url = "https://example.com/a-2.tar.gz"
```

Here the lock still names the previous URL of `a`. Change the URL back, or run `stav fetch --update a` to download the new archive and rewrite the lock.

### E0724

A package manifest `stav.pkg.stav` contains something other than attribute statements with literal values, a dependency name outside `[a-z][a-z0-9-]{0,63}`, a dependency without exactly one of `url` and `path`, a dependency URL that is not an `https://` `.tar.gz` or `.tar.xz` archive, or a `stav` that is not a release such as `0.6` or `0.6.2`. A manifest is data only, so a tool reads it without importing, running or evaluating anything else.

<!-- file: e0724/stav.pkg.stav -->

```stav
import "./other.stav" as other

name = "issue-links"
version = "0.3.0"
```

The manifest checker reports the `import` at its span and reads nothing else. Keep the manifest to attribute statements with literal values, name each dependency with `[a-z][a-z0-9-]{0,63}`, and give each one either an `https://` archive URL or the path of a directory on the same machine, never both. A dependency with both is reported at its name:

<!-- file: stav.pkg.stav -->

```stav
name = "site"
version = "1.0.0"

deps.docs.url = "https://github.com/someone/docs/archive/v0.4.0.tar.gz"
deps.docs.path = "../docs"
```

### E0725

An archive that `stav fetch` downloaded has no package root. The package root is the directory that holds `stav.pkg.stav`: the top level of the archive, or its single top-level directory when the top level holds no `stav.pkg.stav`. An archive of a repository, such as the `archive/<tag>.tar.gz` of GitHub, holds the repository in one directory, which is the package root. An archive whose top level holds no `stav.pkg.stav` and is not a single directory that holds it has no package root, so a manifest in a directory below the top level is not found either. The fetch stops before it publishes anything.

<!-- file: stav.pkg.stav -->

```stav
name = "site"
version = "1.0.0"

deps.docs.url = "https://github.com/someone/docs/archive/v0.4.0.tar.gz"
```

Pack the directory that holds `stav.pkg.stav`, as `tar -czf docs-0.4.0.tar.gz docs`, or its contents, as `tar -C docs -czf docs-0.4.0.tar.gz .`. Both give the same package, since the hash covers the package root and not the archive.

An archive of an older package can hold the manifest under its old name `stav.pkg`. The help says so then. Use a later release of the package, or rename the file in its source and publish a new archive.

### E0726

A package declares a dependency by `path`. Only the manifest of the program may do that: a package that was downloaded, or one read from a directory, may not name a directory of the machine that checks it. `stav fetch` reports it for the manifest of a package it reads, and every check reports it again for the manifest of a package in the cache, so that a lock alone cannot bring one in.

<!-- file: cache/stav/pkgs/b3-f343a9551bde9451d2311e99b6cdbc727770dcbb00e06f2cbc124afa7e149815/stav.pkg.stav -->

```stav
name = "kit"
version = "0.3.0"

deps.docs.path = "../docs"
```

<!-- file: stav.pkg.stav -->

```stav
name = "site"
version = "1.0.0"

deps.kit.url = "https://example.com/kit.tar.gz"
```

With `kit` in the cache and in the lock, `stav check` reports `kit` and names `docs`, whether the program imports `kit` or not. Give `docs` a `url` in the manifest of `kit`, or declare `docs` by `path` in the `stav.pkg.stav` of the program, which every package then uses.

<!-- scratch -->

### E0727

A file names a [host interface](/guide/host-interfaces), and the interface cannot be used: it cannot be found, read or fetched, it is no interface of a format the tool reads, a directive in it is unknown or misplaced, the file or directory that a `#! values-from` line names cannot be read, or one of its sections has an error of its own. The file is not checked further, because every name of the application would be reported as unknown.

<!-- file: e0727.stav -->

```stav
#! host editor

tab_width = 4
```

When no interface named `editor` is installed, `stav check` reports the directive. Install the interface with the application's own command, or name it by a path or a URL. When the interface has errors of its own, the notes give the code and line of each, and the interface should be generated again with the version of the application that the file is written for. When a newer Stav wrote the interface, a note says so, and updating `stav` fixes it.

### E0728

A declaration that only a host interface may hold stands in an ordinary file: a function without `=` and a body, a function whose name has a dot, such as `Buffer.line`, a parameter that is only a type, or an `opaque` declaration. An interface describes functions that the application implements in Rust, so it declares them without a body. Anywhere else, a function needs a body.

```stav
fn width(text: Str) -> Int = 0
```

Give the function parameter names and a body, as above. The same code is reported inside an interface for a host function whose parameters have names, one with type parameters, one that takes or returns an opaque type inside another type, such as `List<Buffer>`, and a method of a type that the module does not declare with `opaque`.

### E0729

A file names its host interface wrongly. The reference of a `#! host` directive, or of the `host` field of a `stav.host.stav` file, is a name such as `editor` or `app/plugin`, a relative path that starts with `./` or `../` and stays inside the repository, or an `https://` URL without user information. The directive is a line comment that starts with `#! ` and is the first thing on its line, after any spaces and tabs. It is one of the leading lines of the file, before anything but comments and blank lines, and a file has at most one. A `stav.host.stav` file holds exactly one field, `host`, with a plain string.

<!-- file: e0729.stav -->

```stav
tab_width = 4
#! host editor
```

Move the directive to the top of the file, and write the reference in one of the three forms.

### E0730

The `#! edition` directive, which declares the [edition](/reference/editions) of a file, is malformed, repeated or misplaced. The directive names the edition with a decimal number without a sign or a leading zero, and nothing follows the number. It is a line comment that starts with `#! ` and is the first thing on its line, after any spaces and tabs. A file has at most one, and it stands among the leading lines of the file, before anything but comments and blank lines.

<!-- file: e0730.stav -->

```stav
#! edition 01

struct Root { port: Int = 80 }
```

<!-- run: check e0730.stav -->

```text
error[E0730]: `01` is not an edition number
  ┌─ e0730.stav:1:12
  │
1 │ #! edition 01
  │            ^^
  │
  = help: write the edition as a decimal number without a sign or a leading zero, such as `#! edition 1`
```

Write the number as the help says, remove the second directive, or move the directive to the top of the file. When the directive is repeated or cannot be read, only the errors of the directives are reported. The rest of the file is not checked and the files that it imports or includes are not read, because what the file says depends on its edition.

### E0731

The `#! edition` directive of a file names an edition that this release of Stav does not read. The message gives the editions that it reads. Editions are numbered from 1. Every release of Stav reads every edition that an earlier release read, so a file of a newer edition needs a newer release.

<!-- file: e0731.stav -->

```stav
#! edition 99

struct Root { port: Int = 80 }
```

<!-- run: check e0731.stav -->

```text
error[E0731]: this release of Stav reads only edition 1, not edition 99
  ┌─ e0731.stav:1:12
  │
1 │ #! edition 99
  │            ^^
  │
  = help: a newer release of Stav reads newer editions
```

Update `stav`, or the application that embeds it, to a release that reads the edition. The rest of the file is not checked and the files that it imports or includes are not read, because the text may be written for an edition that this release does not know.

### E0732

A file declares an edition that this release of Stav reads but that its program does not accept. A host bounds the [editions](/reference/editions) of the files that it checks: the entries, the files that they import and include, and the files of packages. The host's own sources are not bounded. The error stands at the `#! edition` directive, or at the start of a file without one, which is of edition 1. When an `import` or an `include` reached the file, a label points at it. A [host interface](/guide/host-interfaces) carries the bounds of the application in its `#! editions` directive, so `stav check` and the language server refuse the same files as the application.

Write the file in an edition that the program accepts, or have the host accept the edition of the file. The message gives the editions that the program accepts.

### E0733

A file cannot be moved to the next [edition](/reference/editions) as it is written, because it has a construct whose meaning the next edition changes and that no rewrite can keep. `stav fix` and `Checked::fix` rewrite every construct that they can, such as a name that the next edition reads as a keyword, which they quote where the grammar takes a string in its place: an attribute key, the key of a map or struct literal entry, and the label of a block. A name that the next edition reserves anywhere else, such as a field, a binding, a function, a parameter, a variant or an import alias, cannot be quoted, and neither can an operator whose result the next edition changes. Each such construct is reported, and the file is not moved at all, so no file is ever moved halfway.

The help names a form that means the same in both editions. Rewrite the construct in that form in the current edition, for example by renaming the name everywhere it is used, check that the program still gives its value, and move the file again.

### E0734

`stav fix` moved the files of a program to a newer [edition](/reference/editions), and the program evaluates to another value than before. The message names the first attribute whose value differs. The rewrite rules of an edition are made to keep the value of every program, so a difference is a mistake in a rule of Stav, and not in the program. No file is changed.

Report the program so that the rule can be fixed, and move the file by hand in the meantime: change its directive, and rewrite what the edition changes as [moving to a new edition](/guide/moving-editions) describes.

### E0735

The manifest `stav.pkg.stav` of the program, or of a package that it uses, names in its field `stav` the oldest release that the package works with, and this Stav is older. The message gives both releases. Nothing else in the manifest is reported, because it can hold what only a newer Stav knows.

```stav
name    = "greet"
version = "1.0.1"
stav    = "0.6"
```

Install a newer Stav, or depend on an older release of the package. An application that embeds Stav counts with the release that it was built with.

## Final value and rendering

These are reported once the value is merged, when it is checked as a whole, and when it is rendered or converted.

### E0801

A required field has no value. A field is required when it has no default and is not an `Option`. Every missing field of the final value is reported.

<!-- file: e0801.stav -->

```stav
struct Server {
  name: Str
  port: Int = 80
}

struct Root { server: Server }

server { port = 8080 }
```

<!-- run: eval e0801.stav -->

```text
error[E0801]: the required field `server.name` has no value
  ┌─ e0801.stav:8:1
  │
8 │ server { port = 8080 }
  │ ^^^^^^^^^^^^^^^^^^^^^^
  │
  = help: set it, or give the field a default
```

Set the field, or give it a default in the struct.

### E0802

A `Ref<T>` names a label that no block of the target map declares. The help suggests the closest declared label.

<!-- file: e0802.stav -->

```stav
struct Unit {
  exec:  Str
  after: List<Ref<Unit>> = []
}

struct Root { units: Map<Str, Unit> = {} block unit }

unit db { exec = "/usr/bin/db" }
unit api {
  exec  = "/usr/bin/api"
  after = [dbb]
}
```

<!-- run: eval e0802.stav -->

```text
error[E0802]: `units.api.after` refers to `dbb`, which is not a declared `unit`
   ┌─ e0802.stav:11:12
   │
11 │   after = [dbb]
   │            ^^^
   │
   = note: references to `Unit` name the blocks of `unit`
   = help: did you mean `db`?
```

Fix the label, or declare the block it refers to.

### E0803

A value violates a refinement. Refinements of fields are checked on the final value, and refinements of parameters, payload fields and annotated `let` bindings when the value is passed or bound. A call through a function value also checks the refinements of the function type that it is called with, and a note names that type. The refinement of the key type of a map is checked on every key. The diagnostic points at the value and at the declaration of the constraint.

<!-- file: e0803.stav -->

```stav
struct Root { port: Int where 1..=65535 = 80 }
port = 70000
```

<!-- run: eval e0803.stav -->

```text
error[E0803]: value violates a refinement
  ┌─ e0803.stav:2:8
  │
1 │ struct Root { port: Int where 1..=65535 = 80 }
  │                     ------------------- constraint declared here
2 │ port = 70000
  │        ^^^^^
  │        │
  │        70000 is not in 1..=65535
```

Give a value that meets the constraint.

### E0804

The JSON, TOML or YAML renderer cannot express the value in the requested format. All three formats refuse a `Bytes` value even inside a collection or field. The diagnostic identifies the path to the bytes. TOML needs a table at the top, so a list or a scalar cannot be rendered on its own, and a list cannot mix tables and other values.

<!-- file: e0804.stav -->

```stav
struct Root { ports: List<Int> = [80, 443] }
```

<!-- run: eval -o toml --path ports e0804.stav -->

```text
error[E0804]: cannot render `ports` as TOML: TOML needs a table at the top
  ┌─ e0804.stav:1:34
  │
1 │ struct Root { ports: List<Int> = [80, 443] }
  │                                  ^^^^^^^^^
```

Render a struct or a map, or choose JSON or YAML.

### E0805

An attribute path names no attribute of the value, or the attribute does not convert to the Rust type a host asks for. `stav eval --path` reports the first kind.

<!-- file: e0805.stav -->

```stav
struct Root { port: Int = 80 }
```

<!-- run: eval --path prot e0805.stav -->

```text
error[E0805]: there is no attribute `prot`
```

Fix the path. In a host, make the Rust type match the shape of the value.

### E0806

A value fails a `check` clause of its struct. A `check c : m` clause of a struct declares a rule on its fields as a whole: `c` reads them as `self` and has type `Bool`, and `m` is the message. Every `c` runs on each complete value of the struct, on the merged instance of a block as on a struct literal that an expression builds. The diagnostic points at the value and at the clause.

<!-- file: e0806.stav -->

```stav
type Kind = longrun | oneshot
struct Service {
  kind: Kind = longrun
  exec: Option<List<Str>>
  check self.kind != longrun || self.exec != none : "a longrun needs `exec`"
}
struct Root { services: Map<Str, Service> = {} block service }

service db { kind = longrun }
```

<!-- run: eval e0806.stav -->

```text
error[E0806]: a check of `Service` fails
  ┌─ e0806.stav:9:1
  │
5 │   check self.kind != longrun || self.exec != none : "a longrun needs `exec`"
  │   -------------------------------------------------------------------------- check declared here
  ·
9 │ service db { kind = longrun }
  │ ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
  │ │
  │ a longrun needs `exec`
```

Change the value so that `c` holds, change the rule, or give the field a default that keeps it. A rule that needs what the root does not hold, such as a package index, belongs to the host.

### E0807

The value cannot be written as Stav source for the checked root type. An attribute expression requires a visible path of the root type. Declare the root schema under its configured name in the host prelude. A required variant qualifier must be visible in expression scope. Warnings in the generated document prevent rendering. Warnings in captured schema sources are allowed. Verification refuses to call a nondeterministic host function. Every hidden field needs a default. References and `FnName` types are unsupported. A host symbol needs its declared symbol type. Paths must lie inside the destination import root. A struct or variant inside `Data` needs a declared type, and a map inside `Data` needs unique keys in string order. The whole formatted document, including field names and layout, must fit the size limit of a source file, which is 4 MiB unless the host sets another one. If it would be larger, the diagnostic names the field and the limit. A data document must evaluate to the complete supplied value with hidden defaults and the host’s implicit parts. An editable configuration may omit struct fields. Every field it writes must keep its supplied value after merging.

### E0808

An application asked for a data reader, which reads machine-written documents without checking and evaluating them as programs, and the schema needs an evaluation or holds values that are not plain data. The reader supports `Bool`, `Int`, `Float`, `Str`, `Bytes`, `List`, `Set`, `Map`, `Option`, structs and sum types, with refinements by ranges, `nonEmpty` and `matches`.

It refuses `Data`, `Path`, host symbols, references, function names and opaque types, types that contain themselves, an `Option` directly inside an `Option`, and refinements of map keys. It also refuses a `check` clause, a refinement that calls a function, a top-level `let` in the prelude, a host with implicit parts, and a root that the prelude does not declare. It refuses a root whose `RootSpec` marks fields opaque. A hidden field needs a default, unless it is an `Option`.

A default must be a literal as `render_stav` writes it: map keys are strings in quotes, a `Float` has a fraction or an exponent, fields and arguments stand in the order of their declaration, and a variant has no type name in front unless its own name is taken.

```stav
struct Server {
  port: Int = 8000 + 80
}
```

Write the default as a literal.

```stav
struct Server {
  port: Int = 8080
}
```

### E0809

An application evaluated a data document, such as settings in TOML, that has no value in Stav. The text breaks a rule of its format, defines a key twice, nests deeper than 200 levels, or holds a date, a time, an integer outside the range of `Int` or a number that is not finite. The error points at the place in the document. A program that calls `parseToml` gets the same reasons in an `err`.

The same code covers a short form that the application registered for a struct and that cannot work. Its field must be visible and hold no struct or map, and every other field needs a default or an `Option` type. A struct has at most one short form.

Correct the document. Write a date or a time as a string.

### E0821

A capability is in a value that the host renders. A capability is not data: the checker keeps it out of struct fields, sum payloads and `Data`, so a well-typed program cannot reach this. The evaluator refuses a value that holds one rather than rendering it, because the output would hand the program's authority to anything that reads it.

Use the capability inside the call that received it. A rendered value carries no capability.

### E0824

A dynamic call passed a value that does not fit the parameter's declared type, or passed a different number of arguments than the function takes. A host uses a dynamic handle when it has no Rust type for a parameter, and passes each argument as a `Value`. The call checks every argument against the parameter's type before it evaluates anything, so a value that does not fit is reported with the parameter, its type and the first path inside the value where the two differ, and no step is charged before it is reported. A capability is passed as an argument of its own, and a value never stands for one. An argument that the value model cannot hold at all, such as an integer beyond `Int`, and a call with a different number of arguments than the function takes, are reported without a path.

The `stav` command registers no host functions. `stav call` reports this code when an argument does not fit, and so does a program that a host calls through the call API.

Pass a value of the declared type, or change the function's parameter type.

### E0825

A host resumed an exchange from a continuation it persisted, and the function the continuation names is no longer a function of the expected type: it is gone, it takes another number of parameters, or its second parameter is not `List<Response>`. An exchange persists the state and the name of the step function, because a step function is data and not a closure, and it resolves the name again when it resumes, so a program that changed between the two runs stops here rather than running the continuation with mismatched state.

The code belongs to no source file: the host reports it, as `stav fetch` reports its own lock errors, because the failure is a name from an earlier run of the program.

Resume from a continuation of the current program, or start the exchange again from its entry function.

### E0826

An application checked an expression, such as one that was typed at a prompt, and gave it a parameter or an expected type that is wrong. The name of a parameter has to be an identifier that is given once. A type is written as in the first entry file, so a type of a module needs the name that the file imports the module as. The message names the parameter and says what is wrong with its type.

The error is in the application and not in the expression, so it has no file. The `stav` command gives no parameters and never reports it.

Correct the name or the type in the application.

## Warnings

Warnings do not stop checking or evaluation. `stav check` and `stav eval` print them and still succeed.

### W0101

A doc comment, a block of `##` lines, documents nothing. A doc block documents the declaration, field or variant directly after it, and a blank line or an ordinary comment between them ends the block. A doc block before a statement, an import or the end of the file documents nothing either.

<!-- file: w0101.stav -->

```stav
struct Root {
  ## The port to listen on.

  port: Int = 80
}
```

<!-- run: check w0101.stav -->

```text
warning[W0101]: this doc comment documents nothing
  ┌─ w0101.stav:2:3
  │
2 │   ## The port to listen on.
  │   ^^^^^^^^^^^^^^^^^^^^^^^^^
  │
  = help: put it directly above a declaration, field or variant, or write `#` for an ordinary comment
```

Remove the blank line or the comment between the block and its item, or write the block with `#` when it is an ordinary comment.

### W0116

A string holds `${name}`, and `name` is a binding in scope whose value could be inserted. The text stays as it is written, because Stav inserts a value with `#{name}`.

<!-- file: w0116.stav -->

```stav
struct Root {
  tag:   Str
  image: Str
}

let version = "1.4"

tag   = version
image = "server:${version}"
```

<!-- run: check w0116.stav -->

```text
warning[W0116]: `${version}` is plain text and does not insert `version`
  ┌─ w0116.stav:9:17
  │
9 │ image = "server:${version}"
  │                 ^^^^^^^^^^
  │
  = help: write `#{version}` to insert the value
```

Write `#{version}` to insert the value. When the text is meant to hold `${version}`, for example for a shell that expands it, write a raw string such as `r"${version}"` or a multi-line string, which never give this warning. `$version` without braces does not give it either.

### W0301

A file declares a type with the name of a built-in type that is not reserved, such as `FnName`. The declaration wins in that file, so the program keeps its meaning, but the name now stands for two types and a reader may confuse them. The built-in types that a file may shadow are the ones added after the original type names.

<!-- file: w0301.stav -->

```stav
struct FnName { x: Int }

struct Root { a: FnName = FnName { x = 1 } }
```

<!-- run: check w0301.stav -->

```text
warning[W0301]: `FnName` is also the name of a built-in type
  ┌─ w0301.stav:1:8
  │
1 │ struct FnName { x: Int }
  │        ^^^^^^
  │
  = help: the declaration shadows the built-in type in this file
```

Rename the declared type, so that the built-in type stays available under its usual name.

### W0302

A `let` binding or parameter has the name of a variant of the expected sum type, of a symbol or of a block label, and is used where that variant, symbol or reference is expected. When the binding has a type that fits, the binding wins, which is rarely what was meant. When its type does not fit, the name is the variant, the symbol or the reference instead, and the value is that.

<!-- file: w0302.stav -->

```stav
type Level = debug | info | warn | error

struct Root { level: Level = info }

let warn: Level = Level.info

level = warn
```

<!-- run: check w0302.stav -->

```text
warning[W0302]: `warn` refers to a binding, not to the variant of `Level`
  ┌─ w0302.stav:7:9
  │
7 │ level = warn
  │         ^^^^
  │
  = help: rename the binding, or write `Level.warn` for the variant
```

Rename the binding, or write the variant qualified, as in `Level.warn`.

A binding whose type does not fit gives way, so that `let warn = 1` with `level = warn` evaluates to the variant `warn`. The warning is the same, and its message says that the binding has a type that does not fit.

### W0303

Nothing reads a binding. The warning covers a top-level `let` of an entry file or a part file, a `let` statement in a body and a binding of a `let ... in` expression. A binding that only an unread binding reads is unread too, so both get the warning.

<!-- file: w0303.stav -->

```stav
struct Root { port: Int }

let offset = 80

port = 8000
```

<!-- run: check w0303.stav -->

```text
warning[W0303]: nothing reads `offset`
  ┌─ w0303.stav:3:5
  │
3 │ let offset = 80
  │     ^^^^^^
  │
  = help: remove it, or rename it to `_offset` to keep it
```

Read the binding or remove it. To keep it, start its name with `_`, as in `_offset`. Such a name never gets the warning, and what its value reads counts as read.

A top-level `let` of a module, of a prelude file or of a library, or of a file that the program also imports, never gets the warning, because other files can read it, and neither does a parameter. The value of an unread binding is still evaluated, and an error in it is still an error. A program with an error gets no warning of this kind, and neither does a file with a value that the application leaves unchecked, because the read may stand there.

### W0434

A `match` arm can never match, because the arms before it already cover every value it would match.

<!-- file: w0434.stav -->

```stav
type Level = debug | info | warn | error

struct Root { a: Int = 0 }

fn rank(l: Level) -> Int = match l {
  _     => 0
  debug => 1
}
```

<!-- run: check w0434.stav -->

```text
warning[W0434]: this arm can never match
  ┌─ w0434.stav:7:3
  │
7 │   debug => 1
  │   ^^^^^
  │
  = help: remove it, or move it before the arms that cover it
```

Remove the arm, or move it before the arms that cover it.

### W0607

`self` dependencies inside one body may form a cycle. Checking succeeds because merging may replace one of those contributions at a higher priority. This warning also applies inside parts. It includes the edge locations and the dependency chain.

<!-- file: w0607.stav -->

```stav
struct Root {
  version: Str
  tag:     Str
}

version = "#{self.tag}"
tag     = "v#{self.version}"
```

<!-- run: check w0607.stav -->

```text
warning[W0607]: `self` dependencies form a cycle unless something overrides them
  ┌─ w0607.stav:6:11
  │
6 │ version = "#{self.tag}"
  │           ^^^^^^^^^^^^^
  │           │
  │           `Root.version` reads `Root.tag`
7 │ tag     = "v#{self.version}"
  │           ------------------ `Root.tag` reads `Root.version`
  │
  = note: cycle: Root.version -> Root.tag -> Root.version
  = help: set one of the attributes without `self` at a higher priority
```

Set one of the attributes without `self` at a higher priority to break the cycle. The instance graph of winning dependencies and potential declared-default fallbacks is authoritative. If the cycle survives merging, evaluation fails with [E0607](#e0607).

### W0703

The same part file is included twice into one body. A part is [merged once](/reference/merging#a-part-merges-once-per-block) into a block, so the second `include` has no effect.

`w0703.stav`:

<!-- file: w0703.stav -->

```stav
struct Root { tags: List<Str> = [] }

include "./w0703-part.stav"
include "./w0703-part.stav"
```

`w0703-part.stav`:

<!-- file: w0703-part.stav -->

```stav
tags = ["web"]
```

<!-- run: check w0703.stav -->

```text
warning[W0703]: `w0703-part.stav` is already included into this body
  ┌─ w0703.stav:4:1
  │
3 │ include "./w0703-part.stav"
  │ --------------------------- first included here
4 │ include "./w0703-part.stav"
  │ ^^^^^^^^^^^^^^^^^^^^^^^^^^^
  │
  = help: remove one of the includes
```

Remove one of the includes.

### W0727

`stav check` could not revalidate the cached copy of a host interface that a URL names, because the request failed, and checked with the copy. The warning gives the age of the copy. The next check revalidates again, and `stav check --offline` checks with the copy without asking the network.
