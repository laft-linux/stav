# Editions

The language changes through editions. Every source file has exactly one edition, and its edition decides what the text of the file means. A file declares its edition with a directive, and a file without one is of edition 1, so a file written today keeps its meaning in every later release of Stav. Every release reads every edition that an earlier release read.

## The directive

A file declares its edition with `#! edition` and the number of the edition, among its leading lines.

<!-- file: main.stav -->

```stav
# The settings of the web server.
#! edition 1

struct Root { port: Int = 80 }

port = 8080
```

<!-- run: eval main.stav -->

```text
{
  "port": 8080
}
```

These rules decide what is a directive:

- The directive is a line comment that starts with `#! ` and is the first thing on its line, after any spaces and tabs. Indentation does not matter, so formatting a file never changes which of its comments are directives. A comment after code on the same line and text inside a string are never a directive.
- It stands among the leading lines of the file, before anything but comments and blank lines. Other directives, such as `#! host` of a [host interface](/guide/host-interfaces), may stand before or after it.
- The number is decimal, without a sign or a leading zero, and nothing follows it on the line.
- A file has at most one directive.
- A line such as `#! editionx 2` or `#! editions 1 2` is not the directive. It is an ordinary comment.

A malformed, repeated or misplaced directive is [E0730](/reference/error-codes#e0730), and an edition that this release of Stav does not read is [E0731](/reference/error-codes#e0731). When the directive is repeated or cannot be read, only the errors of the directives are reported. The rest of the file is not checked and the files that it imports or includes are not read, because what the file says depends on its edition.

The edition is read before the rest of the file, because how the file is lexed and parsed depends on it. The rules that find the directive are therefore the same in every edition: the file is UTF-8 without a byte order mark, lines end with a line feed, spaces and tabs indent a line, and a `#` starts a comment that runs to the end of the line.

`#! edition 1` means the same as no directive. The formatter keeps the directive as it keeps every comment, and formats the file under its edition.

A program that embeds Stav reads the edition of a text with `stav::edition`, before it checks the text, and the edition of every file of a checked program with `Checked::edition`. It may also bound the editions that it accepts, and a file of an edition outside the bounds is [E0732](/reference/error-codes#e0732). [Embedding in Rust](/guide/embedding#editions) shows how a host chooses them.

## Editions across files

Files of different editions form one program. They import and include each other, and their contributions merge, because values and types are the same in every edition. A value that a file of one edition builds is a value of the same type in a file of any other edition, and equal values are equal whichever files built them.

Every construct takes its meaning from the edition of exactly one file, so the edition of each file is enough to know what a program means:

| Construct | Decided by the edition of |
| --- | --- |
| Lexing, parsing and formatting | the file |
| An expression, statement, pattern or type, with the built-ins and operators that it calls | the file that holds its text |
| The body of a function or a lambda, wherever it is called | the file that declares the function or holds the lambda |
| The field defaults, payload defaults, [refinements](/reference/types#refinements) and [checks](/reference/types#checks) of a struct or sum type, wherever a value of it is built or checked | the file that declares the type |
| The statements of a part, wherever it is included | the file that holds the part: the part file, or the file of the `part` expression |
| What a statement contributes: its path, its value, its priority and what it removes | the file that holds the statement |
| How the contributions at one path [merge](/reference/merging) | the file that declares the nearest field at or above the path |
| Values, types, rendering, canonical JSON, the conversion to Rust types and the error codes | no edition, because they are the same in every edition |

A function that a file of one edition declares therefore computes the same result when a file of another edition calls it, and a type keeps the defaults and checks of its own file wherever it is used.

### How contributions merge

How the contributions at a path merge follows the declaration of the field and never the files that contribute. That covers the order of priorities, the rules for declared defaults and conflicts, and the order of list elements. The nearest field at or above a path is the struct field or the payload field at the path itself. For a path inside a map, list, set or `Data` value, it is the field that holds that value, and for the root it is the root struct.

A field `port: Int` that `schema.stav` declares therefore merges by the edition of `schema.stav`, even when every contribution to `port` comes from files of other editions. The value at a path does not depend on how many files contribute to it, in which order, or of which edition, and adding a file of a newer edition to a program never changes how the contributions of the older files combine. The file that declares a schema decides when its fields take the merge rules of a newer edition, by moving to it.

Changing the edition of one file therefore changes at most the meaning of its own text and how the fields that it declares merge. A program whose files keep their text evaluates to the same value in every later release.

## Moving a file

A file never has to move to a newer edition. When it should, [`stav fix`](/reference/cli#stav-fix) moves it one edition at a time and proves that the program keeps its value, as [moving to a new edition](/guide/moving-editions) explains.

## The editions

| Edition | Changes |
| --- | --- |
| 1 | The language that this documentation describes. Every file without a directive is of edition 1. |

## How the language changes

A release of Stav never changes what a file of a released edition means. A change of meaning, such as a new keyword, an operator or built-in that computes something else, or a new rule for merging, waits for the next edition, and a file takes it only when it moves to that edition. A new built-in needs no edition, because a binding of the same name shadows it.

Bugs are fixed in place. When Stav does something that contradicts the documentation of an edition, or breaks a guarantee of the language such as totality or determinism, the fix applies to every edition, and old files do not keep the bug. Such a fix is a breaking change, and the release notes name it.

Every edition has to be maintained for good, and every program that wants it has to move its files, so editions are few and gather many changes:

- An edition is cut only when an accepted design decision gathers the changes that wait for it. No calendar sets when one comes, and at most one edition is cut in a year.
- Editions are never removed. Every release reads every edition that an earlier release read, with the same meaning.
- A release that adds an edition is not a breaking release, because no existing file changes its meaning.

A release that adds an edition ships all of these:

- Its row in the table above, which lists every change. Each change has a test program that gives a different result in the two editions.
- For every change that can alter the value of a program or make it fail, a rewrite that moves a file to the new edition and keeps its value. Where no rewrite keeps the value, an error names a form that means the same in both editions, so that the file can be rewritten before it moves. A change that only turns an error into a value needs neither, because no program that evaluated relied on the error.
- A test that moves every program of the frozen corpus of the previous edition to the new edition and finds that each one keeps its value or reports only the errors that ask for a rewrite by hand.
- The frozen corpus of the new edition.
- A guide page that lists the changes and how to move a file, the entries of new error codes, and highlighting for the syntax of the new edition.

The frozen corpus of an edition is a copy of the test programs of Stav that check under it, taken when the edition is released, with the value of every program and the code and location of every error. It never changes afterwards, except that a breaking fix of a bug updates the recorded results of the programs whose results it changes, and its release notes name them. Every later release must evaluate each of its programs to the same value, or report the same errors at the same places, and a list of hashes kept beside the corpus makes any edit to it fail the test. Messages and help are not frozen, because they may improve in any release.
