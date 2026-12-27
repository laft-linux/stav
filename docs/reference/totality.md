# Totality and limits

Evaluation of a Stav program that type checks always terminates under the `config` profile, the default. No program can loop forever, recurse without end or wait on anything outside itself. The `script` profile allows recursion between named functions, and there the step and depth limits are the only bound on how long an evaluation runs. This page lists the rules that make `config` total, and describes the limits that stop programs which would terminate, but only after doing far too much work, under either profile.

## The rules

The checker enforces each of these rules before anything is evaluated, except the last check of `self` dependencies, which runs once the merge has determined every contribution it may evaluate.

| Rule | Violation |
|---|---|
| Under `config`, functions cannot call themselves, directly or through other functions. | [`E0610`](/reference/error-codes#e0610) |
| A `let` cannot use itself or a binding that comes after it. | [`E0305`](/reference/error-codes#e0305) |
| Types cannot contain themselves. | [`E0410`](/reference/error-codes#e0410) |
| Loops and comprehensions run only over collections that already exist. | not expressible |
| Imports and part files cannot form a cycle. | [`E0703`](/reference/error-codes#e0703) |
| `self` dependencies of every contribution the merge may evaluate cannot form a cycle in the instance graph. | [`E0607`](/reference/error-codes#e0607) |

### No recursion

The call graph has an edge from a function to every named function whose name appears in its body, whether it is called there or passed on as a value. Under `config` the graph must be acyclic, across modules too. Under `script` a cycle of named functions is allowed, and the checker refuses only a cycle that holds a `let`, a field default or a type alias.

<!-- file: recursion.stav -->

```stav
struct Root { result: Int = fact(5) }

fn fact(n: Int) -> Int = if n == 0 { 1 } else { n * fact(n - 1) }
```

<!-- run: check recursion.stav -->

```text
error[E0610]: `fact` calls itself
  ┌─ recursion.stav:3:53
  │
3 │ fn fact(n: Int) -> Int = if n == 0 { 1 } else { n * fact(n - 1) }
  │                                                     ^^^^
  │
  = note: cycle: `fact` -> `fact`
  = note: evaluation must terminate, so functions cannot recurse
  = note: the `script` profile allows recursion between functions
  = help: iterate with `fold` over `range(...)`, for example `fold(range(1, n + 1), 1, fn(acc: Int, i: Int) = acc * i)`
```

Functions that call each other in a cycle are rejected the same way, and the note lists the whole cycle:

<!-- file: mutual.stav -->

```stav
struct Root { even: Bool = is_even(4) }

fn is_even(n: Int) -> Bool = if n == 0 { true } else { is_odd(n - 1) }

fn is_odd(n: Int) -> Bool = if n == 0 { false } else { is_even(n - 1) }
```

<!-- run: check mutual.stav -->

```text
error[E0610]: functions may not call each other in a cycle
  ┌─ mutual.stav:3:56
  │
3 │ fn is_even(n: Int) -> Bool = if n == 0 { true } else { is_odd(n - 1) }
  │                                                        ^^^^^^
  │
  = note: cycle: `is_even` -> `is_odd` -> `is_even`
  = note: evaluation must terminate, so functions cannot recurse
  = note: the `script` profile allows recursion between functions
  = help: iterate with `fold` over `range(...)`, for example `fold(range(1, n + 1), 1, fn(acc: Int, i: Int) = acc * i)`
```

A lambda has no name, so it cannot refer to itself either. Builtins are not values and cannot be used to build a loop.

### No recursive bindings

A `let` sees only the bindings before it. A binding that uses itself, or one declared later, is rejected:

<!-- file: letrec.stav -->

```stav
struct Root { n: Int = 0 }

let a = b + 1
let b = a + 1

n = a
```

<!-- run: check letrec.stav -->

```text
error[E0305]: `b` is used in its own definition or before it
  ┌─ letrec.stav:3:9
  │
3 │ let a = b + 1
  │         ^
  │
  = help: a `let` can only use the declarations before it
```

### No recursive types

Under `config`, a struct or sum type cannot contain itself, directly or through `List`, `Set`, `Map`, `Option` or the payload of a variant. Every value is therefore a finite tree whose depth the types bound. Under `script`, a recursive type is allowed when it has a value that holds no value of itself: `none` for an `Option`, an empty collection, `{}` for a struct whose fields all stop, or a variant that does not lead back into the cycle. A field of a recursive type may default only to `none`, `[]` or `{}`, because any other default would build another value of the type. A configuration that needs a graph refers to other values by label with `Ref<T>`, which [types](/reference/types) describes.

<!-- file: rectype.stav -->

```stav
struct Node {
  name:     Str
  children: List<Node> = []
}

struct Root { tree: Option<Node> }
```

<!-- run: check rectype.stav -->

```text
error[E0410]: `Node` contains itself
  ┌─ rectype.stav:3:3
  │
3 │   children: List<Node> = []
  │   ^^^^^^^^
  │
  = note: cycle: Node -> Node
  = note: the `script` profile allows a recursive type that stops at a value
  = help: values must be finite trees, so refer to other values by label with `Ref<T>`
```

### Finite iteration

`for` statements, comprehensions and the builtins `map`, `filter`, `fold`, `sortBy`, `any`, `all`, `mapValues` and `filterMap` all iterate over a collection that has already been computed. `range(start, end)` builds a finite list from two integers. There is no loop whose end depends on a condition, so every iteration has a known number of steps before it starts.

### Acyclic files

Imports and part files form a graph that must be acyclic. A file that includes itself, directly or through other files, is rejected:

<!-- file: includes.stav -->

```stav
struct Root { tags: List<Str> = [] }

include "./a.stav"
```

<!-- file: a.stav -->

```stav
include "./b.stav"
```

<!-- file: b.stav -->

```stav
include "./a.stav"
```

<!-- run: check includes.stav -->

```text
error[E0703]: imports and part files form a cycle
  ┌─ b.stav:1:1
  │
1 │ include "./a.stav"
  │ ^^^^^^^^^^^^^^^^^^
  │
  = note: cycle: a.stav -> b.stav -> a.stav
```

### Acyclic `self`

An attribute computed from `self` is evaluated after the attributes it reads. Two attributes that read each other would leave both undefined. The checker reports a cycle within one body as the provisional warning [`W0607`](/reference/error-codes#w0607), without rejecting the program. Another entry or included part can override an edge with a constant and break the cycle. After merging, the evaluator checks every contribution the merge may evaluate in each block instance, before resolving its late values. This includes lower whole values whose paths are not covered and declared defaults that may fill instances created by higher contributions. A cycle that survives is the error [`E0607`](/reference/error-codes#e0607). Dependencies from distinct instances are never combined. [Cycles](/guide/self#cycles) explains both checks.

The static instance check also covers struct instances created by computed-key entries of participating default literals, recursively, without evaluating their keys. It uses placeholder paths `P.m.#i`, numbered from zero among the computed entries of the literal, with per-child literal and declared-default nodes, containment edges and dependencies. Reads written in the entry's value still start at the map field. A cycle among the placeholder's defaults is E0607 citing its dependency edges before any deferred value runs, regardless of an enclosing whole value's result. [Computed keys and cycles](/guide/self#computed-keys-in-declared-defaults) shows an example.

Opaque [struct values built by expressions](/guide/self#defaults-in-constructed-values), such as function results or list elements, retain a separate construction-time guard. Each omitted default runs at most once per construction, and reading a default that is still running stops with E0607.

<!-- file: selfcycle.stav -->

```stav
struct Package {
  version: Str
  tag:     Str
}

struct Root { packages: Map<Str, Package> = {} block package }

package codec {
  version = "#{self.tag}"
  tag     = "v#{self.version}"
}
```

<!-- run: check selfcycle.stav -->

```text
warning[W0607]: `self` dependencies form a cycle unless something overrides them
   ┌─ selfcycle.stav:9:13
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
```

Checking succeeds with that warning. Without an override, both edges win and evaluation fails:

<!-- run: eval selfcycle.stav -->

```text
warning[W0607]: `self` dependencies form a cycle unless something overrides them
   ┌─ selfcycle.stav:9:13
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
   ┌─ selfcycle.stav:9:13
   │
 9 │   version = "#{self.tag}"
   │             ^^^^^^^^^^^^^
   │             │
   │             `packages.codec.version` reads `packages.codec.tag`
10 │   tag     = "v#{self.version}"
   │             ------------------ `packages.codec.tag` reads `packages.codec.version`
   │
   = note: cycle: packages.codec.version -> packages.codec.tag -> packages.codec.version
```

## Why evaluation terminates

Take any `config` program that passes these checks. Because the call graph is acyclic, every call to a named function can be replaced by the body of that function, and the replacing stops after finitely many steps. What remains is one large expression built from values, operators, lambdas, conditionals and iteration over finite collections.

A lambda could only call itself if it received itself as an argument, and the type of such a parameter would have to contain itself. Types cannot, so no lambda can reach itself. The only repetition left is iteration, which runs a fixed number of times over collections that already exist. Each expression thus reaches a value in a finite number of steps.

Statements add a finite amount of work each. A `for` runs once per element. Imports and includes unfold finitely, because their graphs are acyclic. Merging processes finitely many contributions. Before resolving late values, merging checks the dependencies of every contribution it may evaluate and rejects any cycle, including cycles in placeholder instances created by computed-key entries of participating default literals. Each participating deferred `self` value then runs at most once in that acyclic dependency order. Defaults of expression-built structs also terminate: each omitted field is computed at most once, and a read of a default that is still running stops with E0607. The whole evaluation therefore ends.

Under `script` the first step does not apply, because a named function may call itself. There the argument stops at the limits: a recursion that does not terminate reaches the step or depth limit, and the evaluation ends with `E0611` or `E0617` rather than running forever.

## Bounded iteration

Where a recursive definition would be natural, a Stav program iterates instead. `fold` over a `range` covers counting loops, and comprehensions cover the rest:

<!-- file: bounded.stav -->

```stav
struct Root {
  factorial: Int = factorial(10)
  ports:     List<Int> = ports(8000, 4)
  triangle:  List<Int> = []
}

fn factorial(n: Int where 0..=20) -> Int =
  fold(range(1, n + 1), 1, fn(acc: Int, i: Int) = acc * i)

fn ports(base: Int, count: Int where 1..=100) -> List<Int> =
  [for i in range(0, count) -> base + i]

triangle = [for n in range(1, 6) -> fold(range(1, n + 1), 0, fn(acc: Int, i: Int) = acc + i)]
```

<!-- run: eval -o toml bounded.stav -->

```toml
factorial = 3628800
ports = [8000, 8001, 8002, 8003]
triangle = [1, 3, 6, 10, 15]
```

The refinement `0..=20` on `factorial` keeps the result inside the range of `Int`. Past `20!`, the multiplication would overflow, which is [`E0601`](/reference/error-codes#e0601).

## Limits

Terminating is not the same as finishing quickly. Nested folds can build a string that doubles in length at every step, and a program can be total and still need more memory than any machine has. Evaluation therefore runs within limits, and crossing one stops it with an error that points at the expression responsible.

| Limit | Default | Error |
|---|---|---|
| evaluation steps | 50 000 000 | [`E0611`](/reference/error-codes#e0611) |
| total size of the values built and of their copies | 512 MiB | [`E0612`](/reference/error-codes#e0612) |
| length of one string | 16 MiB | [`E0612`](/reference/error-codes#e0612) |
| number of elements of one list, set or map | 10 000 000 | [`E0612`](/reference/error-codes#e0612) |
| depth of calls and values | 1000 | [`E0617`](/reference/error-codes#e0617) |

The size limit bounds the memory that an evaluation can take. It counts:

- the bytes of every string and byte sequence that evaluation builds, and for every collection 128 bytes and 16 for each element, intermediate values and the maps, lists and sets that a merge of `Data` reads included,
- 256 bytes for every part of a value that evaluation turns into another form, hidden fields included, and the bytes of the strings, byte sequences and keys in it and of the names of its types, fields and variants, where a type such as `Pair<Pair<Int>>` has its whole name,
- 768 bytes for every contribution that a value splits into, also when it loses, 24 bytes for every step of its path and the bytes of its key,
- the bytes of the label of a block and of the key of an entry each time a statement with it runs,
- 256 bytes for every reference that names no declared block, and the bytes of its path and label,
- 256 bytes for every symbol in the output, and the bytes of its path, its type and its text,
- the compiled form of every [regular expression](#regular-expressions) and the memory that `captures` needs.

Evaluation counts one step for:

- every expression and every statement it evaluates,
- every element of every collection it builds, and every 64 bytes of the strings and byte sequences it builds and of the elements of its collections, which count 16 bytes each,
- every key it checks for duplicates in a map literal or a map comprehension,
- every entry of the `Data` maps and every element of the lists and sets it merges,
- every part of a value that it splits into contributions to separate attributes, also when those contributions lose,
- every part of a value that it checks against a type with a refinement, at each place that gives the value such a type,
- every part of a value that it turns into another form, which happens to the output, to the arguments of a host function, to the result of a call from the host, to a top level value that calls from the host use, to the argument of `toJson` and to the result of any call whose type names an instantiation of a generic type,
- every pair of parts that it compares for equality, and every 64 bytes of two strings, keys or byte sequences of one length,
- every `include` from one body to another that it follows to find the `default(...)` winners that an including body overrides, once from each body however many attributes have such winners, and every body it then tests at an attribute against the bodies that another winner's body includes ([merging](/reference/merging#defaults-through-include)),
- the size of every [regular expression](#regular-expressions) it compiles, and the work of every match,
- every 64 bytes of every string that it gives to a built-in function, checks against a refinement, sorts, orders with `<` and its like, or looks up in a map.

A part of a value is a field, an element, an entry or a scalar. A part that occurs at several places of a value counts at each of them. A small program can bind a value to a name and use it twice, then bind the result and use that twice, so a value can have far more parts than the program has expressions.

The depth limit counts calls and expressions, and every collection that holds another. Stav grows the stack of its own walks as it needs to, so the limit describes the shape of a program rather than the stack of the host's thread. A host sets the limit through `Limits::depth`, and a host that drops a deep value on a small stack calls `Value::drop_deep` instead of dropping it directly.

### Regular expressions

A short pattern can need much work and memory, because it repeats its parts and because one class can stand for hundreds of ranges. So the charges follow two numbers of its syntax. The **size** bounds what compiling builds, and the **width** bounds how many places of the pattern can read one byte of the string.

| Part of the pattern | Size | Width |
|---|---|---|
| a character, an assertion such as `^` or `\b`, or nothing | 1 | 1 |
| a character outside ASCII, or a letter where case is ignored | 4 | 4 |
| a class in brackets that matches only ASCII | 1 for each item | 1 |
| `.`, `\s`, and every other class in brackets | 40, and the size of its items | 4 |
| `\d` | 600 | 4 |
| `\w` | 6400 | 4 |
| `\p{...}` | 3000, or 20 000 where case is ignored | 4 |
| a range that ends outside ASCII where case is ignored | 3000, and 1 for each 10 characters it spans | 4 |
| a group | its content and 2 | its content and 1 |
| a sequence or an alternation | the sum of its parts and 1 | the sum of its parts |
| a repetition | its content and 1, times the largest count | its content times the largest count |

A repetition without a largest count, such as `*` or `{3,}`, counts with the smallest one, and at least once. Where case is ignored, a class with a letter matches more than ASCII.

- Compiling costs a step for each unit of the size, at least one for each byte of the pattern and at most 500 000. It counts 4096 bytes, the bytes of the pattern and 32 for each of these steps toward the size limit. An evaluation compiles each distinct pattern once.
- A match costs a step for each 16 bytes of the string, times the width. For `captures`, each group adds a sixteenth of that, and the largest call of an evaluation counts 32 bytes for each unit of the width times the number of groups toward the size limit.

For example, `[a-z][a-z0-9-]{0,62}` has the size 250 and the width 63, so matching a name of 20 bytes costs 79 steps. `\w+` has the size 6401.

Three limits are fixed: the text of a pattern has at most 128 KiB, its size with every repetition counted once is at most 500 000, and its compiled form has at most 1 MiB. A pattern over one of them is [`E0415`](/reference/error-codes#e0415) as a literal and [`E0609`](/reference/error-codes#e0609) when it is computed.

### Step limit

The `stav` command takes the step limit from `--fuel`. A program that embeds Stav sets every limit through `Limits`, as [embedding in Rust](/guide/embedding) shows.

<!-- file: steps.stav -->

```stav
struct Root { total: Int = 0 }

total = fold(range(0, 1000), 0, fn(acc: Int, i: Int) = acc + i)
```

<!-- run: eval --fuel 1000 steps.stav -->

```text
error[E0611]: evaluation needs more than 1000 steps
  ┌─ steps.stav:3:14
  │
3 │ total = fold(range(0, 1000), 0, fn(acc: Int, i: Int) = acc + i)
  │              ^^^^^^^^^^^^^^
  │
  = help: make the computation smaller, or raise the step limit
```

With the default limit, the same program evaluates at once:

<!-- run: eval steps.stav -->

```json
{
  "total": 499500
}
```

### What a step costs

Most expressions cost one step. An expression that builds a collection or a long string costs more, in proportion to the size of what it builds. Reading an element of a list costs the same for a short list and for a long one. So does passing a list to a function, unless the type of the parameter has a refinement, which every element is then checked against.

Joining two lists with `++` builds a new list, so it costs a step for every element of both, also for those that were there before. A `fold` that adds one element at a time copies the whole list for every element. For a list of 1000 elements, that is about half a million copied elements, and for a list of twice the length it is four times as many:

<!-- file: growing.stav -->

```stav
struct Root { squares: List<Int> = [] }

squares = fold(range(0, 1000), [], fn(acc: List<Int>, i: Int) = acc ++ [i * i])
```

<!-- run: eval --fuel 20000 growing.stav -->

```text
error[E0611]: evaluation needs more than 20000 steps
  ┌─ growing.stav:3:65
  │
3 │ squares = fold(range(0, 1000), [], fn(acc: List<Int>, i: Int) = acc ++ [i * i])
  │           ------------------------------------------------------^^^^^^^^^^^^^^-
  │           │                                                      
  │           in this call of `fn`
  │
  = help: build the list in linear time with a comprehension, `map` or a `for` statement, or raise the step limit
```

A comprehension, `map` and a `for` statement build the list once, so a list of twice the length costs about twice as many steps. This program gives the same list and stays within the same limit:

<!-- file: linear.stav -->

```stav
struct Root { squares: List<Int> = [] }

squares = [for i in range(0, 1000) -> i * i]
```

<!-- run: eval --fuel 20000 linear.stav -->

A string that grows in a `fold` is copied in the same way, at a step for every 64 bytes. `join` builds the whole string once. A `fold` whose accumulator is a number copies nothing, and is as cheap for each element as a comprehension.

### Size limits

This fold doubles a string forty times. It would end, but with a string of about a thousand billion bytes. The string limit stops it within milliseconds:

<!-- file: doubling.stav -->

```stav
struct Root { text: Str = "" }

text = fold(range(0, 40), "x", fn(s: Str, i: Int) = s ++ s)
```

<!-- run: eval doubling.stav -->

```text
error[E0612]: a string is longer than 16777216 bytes
  ┌─ doubling.stav:3:53
  │
3 │ text = fold(range(0, 40), "x", fn(s: Str, i: Int) = s ++ s)
  │        ---------------------------------------------^^^^^^-
  │        │                                             
  │        in this call of `fn`
  │
  = help: make the value smaller, or raise the size limits
```

## Purity and determinism

Evaluation reads nothing except the source files and the host functions that the host provides. Stav itself has no access to environment variables, the clock, the network, randomness or any other file. Path literals name files, but Stav never reads them. A host function may read such things, and the host that registers one marks it as not deterministic, so that `Checked::may_be_nondeterministic` tells the host when a program names it. The `stav` command registers no host function.

Without such a function, the same files always give the same value, byte for byte. Maps and sets are kept in canonical order, contributions are ordered by their place in the source, and nothing depends on hashing or memory addresses. The order of diagnostics is fixed in the same way. Canonical JSON, printed by `stav eval --canonical`, is a stable form of a value to compare or hash. See [the stav command](/reference/cli).
