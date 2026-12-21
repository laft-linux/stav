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

A program that embeds Stav reads the edition of a text with `stav::edition`, before it checks the text, and the edition of every file of a checked program with `Checked::edition`.

## The editions

| Edition | Changes |
| --- | --- |
| 1 | The language that this documentation describes. Every file without a directive is of edition 1. |
