# Host interfaces

An application that embeds Stav gives the files written for it more than the language has: a prelude with its settings, host modules with functions written in Rust, opaque types and symbol types. The application checks those files with its own host. `stav check` and the language server know nothing of it, so they report every name that the application provides as unknown.

A **host interface** describes what an application provides, in one Stav file. A file that names the interface is checked by `stav check` and by the editor as the application checks it: types, fields, function signatures and doc comments all come from the interface. One language server serves every application, each through its own interface.

## Naming the interface

A file names its interface with a directive among its leading lines:

```stav
#! host editor

import "editor/ui" as ui

tab_width = ui.width("\t")
```

A directive is a line comment that starts with `#! ` and is the first thing on its line, after any spaces and tabs. Only comments and blank lines may stand before it. An application that checks with its own host can ignore the directive or read it to choose a host.

A directory of configuration files can name the interface once instead, in a file named `stav.host.stav`:

```stav
host = "editor"
```

It applies to Stav programs in its directory and below. Its old name `stav.host` still works, and `stav.host.stav` wins when a directory holds both. `stav check stav.host.stav` checks the file itself. The package manifest `stav.pkg.stav` and lock `stav.lock.stav` each use their own schema. The search for `stav.host.stav` goes up from the file's directory and stops at the first `stav.host.stav`, at the root of a repository, at the home directory and at the root of the filesystem. A `stav.host.stav` that neither you nor root owns, one that lies in a directory that every user can write, and one that is a symbolic link are ignored. A directive in the file wins over a `stav.host.stav`.

When an entry includes or imports other files, only the interface of the entry counts. Its imports may reach any file of its repository, such as a `../common/` module that several files share. A part file that names no interface is checked through the entry that includes it.

## Where an interface comes from

The reference after `#! host`, or in `stav.host.stav`, takes one of three forms:

| Form | Example | Read from |
|---|---|---|
| A name | `editor`, `editor/plugin` | `stav/hosts/<name>.stav` in `$XDG_DATA_HOME` (by default `~/.local/share`), else in the first directory of `$XDG_DATA_DIRS` (by default `/usr/local/share` and `/usr/share`) that has it |
| A relative path | `./host.stav` | The file, relative to the file or `stav.host.stav` that names it. It must stay inside the repository, or inside that directory when there is no repository. |
| An `https://` URL | `https://example.com/editor/1.4/host.stav` | A copy in `$XDG_CACHE_HOME/stav/hosts/` |

An application installs its interface under its name, as it installs a manual page, so a name is what most files use. An installed interface is read again for every check, so it matches the installed application. The editor reads it again when it checks an open file next. A relative path suits the repository of the application itself. It is the one form that needs no user directory, so it also works where neither `HOME` nor the variables above are set. While such an interface is open in the editor, the files that name it are checked against its unsaved text.

A copy of a URL is used for an hour, and then revalidated with a conditional request, which costs little when nothing changed. `stav check` revalidates before it checks. When the request fails, it checks with the copy and warns with [W0727](/reference/error-codes#w0727). `stav check --offline` never touches the network. The language server never makes a check wait: it checks with the copy and revalidates in the background. Before it downloads a URL for the first time, it asks.

## What is checked

Against an interface, `stav check` and the editor report syntax errors, type errors and the errors of totality. Once a file has none of these, they **validate** it: they evaluate it as far as the files alone decide, and report the errors that no application can avoid, as [Evaluation errors](#evaluation-errors) shows. An error means that every evaluation of the file fails. The application may fail earlier with another error, for example one of its own functions. The other errors of evaluation come from the application itself. `stav eval`, `stav why` and `stav call` refuse a file that names an interface, because only the application has its value.

An interface that cannot be found, read or used is [E0727](/reference/error-codes#e0727), reported at the directive. A mistake in naming one is [E0729](/reference/error-codes#e0729).

## Selecting a bundled interface

An application can ship interfaces for several schemas. Call `stav::host_directive` on the entry text before checking it. The result borrows the name, relative path or URL from the text. It also gives the byte span of the directive. A missing directive gives `Ok(None)`. A misplaced or repeated directive, or an unrecognized reference form, gives `E0729`. A relative path must start with `./` or `../`, contain no NUL byte and end in a component other than `.`, `..` or the empty string.

The library recognizes `https://` followed by nonempty text free of whitespace and control characters. For example, it returns `HostRef::Url` for `https://example.org:no/i.stav`. The caller validates the URL with its fetcher during interface lookup. Both `stav check` and the language server report `E0729` for the invalid port at that point.

For example, an editor can accept files that name either its settings interface or its plugin interface. Here it selects the bundled interface by name and checks the entry against its root.

```rust
use stav::{Diagnostics, Host, HostRef, ImportRoot, MemoryLoader, check, host_directive};

# const SETTINGS: &str = "#! interface 1 stav 0.1.0\n#! root Settings\nstruct Settings { tab_width: Int }\n";
# const PLUGIN: &str = "#! interface 1 stav 0.1.0\n#! root Plugin\nstruct Plugin { enabled: Bool }\n";
let entry = "config/entry.stav";
let text = "#! host editor/plugin\nenabled = true\n";
let directive = host_directive(text)
    .map_err(|error| Diagnostics::single(entry.into(), text, error))?
    .ok_or("the entry must name an interface")?;
let (file, interface) = match directive.reference {
    HostRef::Name("editor") => ("settings.stav", SETTINGS),
    HostRef::Name("editor/plugin") => ("plugin.stav", PLUGIN),
    _ => return Err("the entry must name a bundled interface".into()),
};

let loader = MemoryLoader::new().with_file(entry, text);
let (host, mut root) = Host::from_interface(file, interface, loader)?;
root.entries.push(entry.into());
root.import_roots.push(ImportRoot::new("config"));
check(&host, &root)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

`host_directive` reads only the supplied text. An application that accepts path or URL references decides how to resolve them. The directory search for `stav.host.stav` belongs to `stav check` and the language server.

## The interface file

This is a small interface, and a configuration file that names it by a path:

<!-- file: host.stav -->

```stav
#! interface 1 stav 0.6.0
#! root Config

## The settings of the editor.
struct Config {
  ## The name in the title bar.
  title: Str
  ## Columns per tab.
  tab_width: Int where 1..=16 = 4
}

#! module editor/ui

## The width of a text in columns.
fn width(Str) -> Int

## A buffer that the editor has open.
opaque Buffer
## The line at a zero-based index, if the buffer has one.
fn Buffer.line(Int) -> Option<Str>
```

<!-- file: config.stav -->

```stav
#! host ./host.stav

import "editor/ui" as ui

tab_width = ui.width(4)
```

<!-- run: check config.stav -->

```text
error[E0401]: expected `Str`, found `Int`
  ┌─ config.stav:5:22
  │
5 │ tab_width = ui.width(4)
  │                      ^
  │
  = note: `ui.width` has the signature `Fn(Str) -> Int`
```

The file has a header and sections:

- **Header.** `#! interface 1 stav <version>` is the first line. It gives the version of the format and of the Stav that wrote the file. The header may go on with `#! root <Struct>` or `#! library`, `#! profile config` or `#! profile script`, `#! unique-attributes` when a body may not set one attribute twice ([E0310](/reference/error-codes#e0310)), `#! opaque <Struct>.<field>` for each opaque field, `#! symbol <Name> <constructor> [words] [strings] [complete]` for each symbol type, where `complete` says that its values are all there are ([E0450](/reference/error-codes#e0450)), `#! values <Name> <value>...` after it for the values that completion offers for it, eight to a line, or one `#! values-from <Name> <source>` that says where the values live, `#! package-module <path>` for each host module that packages may import, `#! edition <N>` for the [edition](/reference/editions) of the interface and so of every section, `#! editions <min> <max>` for the editions that the files checked against it may declare ([E0732](/reference/error-codes#e0732)), and `#! implicit-refs <Struct>`, once for each struct whose references may name labels that the application derives and no block declares. An instance of a generic struct is named with its arguments, such as `User<Int>`. Without `#! edition`, the interface is of edition 1, and without `#! editions`, the files must be of edition 1, which is what an interface written before editions means. A maximum beyond the editions that a tool reads stands for the newest one it reads, and an interface of an edition that it does not read is [E0727](/reference/error-codes#e0727).
- **Prelude.** What follows the header, up to the first `#! module` or `#! part`, is the prelude: declarations in scope in every file.
- **Modules.** Each `#! module <path>` starts the source of one module, a host module such as `editor/ui` or a standard module such as `std/strings`.
- **Parts.** After the modules, each `#! part <name>` starts one implicit part of the application, which is a part file that every program begins with. It holds statements, such as `title = default("untitled")`. The name is the rest of the line, and no two parts share one. A `#! part` line with nothing below it stands for a part whose text comes from data, such as the settings of one machine, and says only that there is such a part. A part that the application leaves empty holds a comment instead. An interface with `#! library` has no parts.

A module section holds declarations, and two forms that only an interface may hold. A **host function** is a `fn` without `=` and a body, whose parameters are only types, such as `fn width(Str) -> Int`. An **opaque type** is declared with `opaque <Name>`, and its methods are host functions named by the type, a dot and the method, such as `fn Buffer.line(Int) -> Option<Str>`. Anywhere else, both forms are [E0728](/reference/error-codes#e0728). As in the application, a function whose signature names a type of a module that the file does not import cannot be called. The standard modules are those of the interface alone, so `--std` does not apply.

A `#! values-from` line keeps a list that grows, such as the people of a repository, out of the interface, so the interface does not change when the list does. Its source takes one of two forms, with paths relative to the interface file:

| Source | Example | The values |
| --- | --- | --- |
| `labels <file> <kind>` | `labels ../maintainers.stav maintainer` | The labels of the top-level blocks of kind `<kind>` in the file, written as a word or a plain string. An interpolated label is left out. |
| `paths <pattern>` | `paths ../packages/*/package.stav` | The names that the one `*` of the pattern matches among the paths that exist. The `*` stands for a whole name, and names that start with `.` are left out. |

Current and legacy package manifests and locks cannot supply block labels. A tool reads the source again every time it checks a file, so a new block or directory counts at once. The file or directory must lie inside the import root of the file being checked, so an interface installed by name or fetched from a URL cannot use it. A source that is missing, leaves the import root or does not parse is [E0727](/reference/error-codes#e0727) at its line.

`stav check host.stav` checks an interface itself and reports its errors and warnings in full, and so does the editor. A check of a file that names the interface leaves out [`W0116`](/reference/error-codes#w0116) and [`W0303`](/reference/error-codes#w0303) for the text of the interface, because its author is the one who can change it.

## Evaluation errors

The host functions of an interface have no body, so a tool cannot evaluate a file as the application does. It can still find the errors that do not depend on what the application supplies. Validation evaluates the file with every such value unknown: the result of each host function and of each method of an opaque type, the top-level `let` bindings of its host modules, its opaque values and its symbols. What depends on an unknown value is unknown too, and an unknown value is never an error. A function that the interface holds with its body, in the prelude or in a module, runs as a function of the file does.

The interface above requires a `title`, and nothing in this file or in the interface sets one:

<!-- file: untitled.stav -->

```stav
#! host ./host.stav

tab_width = 8
```

<!-- run: check untitled.stav -->

```text
error[E0801]: the required field `title` has no value
  ┌─ untitled.stav:1:1
  │
1 │ #! host ./host.stav
  │ ^
  │
  = help: set it, or give the field a default
```

A value that a file computes on its own and that fails a refinement is reported in the same way, and so is a division by zero, a conflict between two statements or a reference to a block that does not exist.

The refinement of `tab_width` also rejects a width above 16. Here the application decides the width, so `stav check` accepts the file:

<!-- file: measured.stav -->

```stav
#! host ./host.stav

import "editor/ui" as ui

title = "notes"
tab_width = ui.width("a text that may be too wide")
```

<!-- run: check measured.stav -->

When the application evaluates the file and `ui.width` returns 27, it reports [E0803](/reference/error-codes#e0803). A file without errors from `stav check` can therefore still fail in the application. These errors are also left to it:

- An error in a statement that may not run, because its condition depends on the application.
- An error in what a part from data may change. An implicit part comes before the file and may force or delete any attribute, so against an interface with a `#! part` line that has nothing below it, few errors are certain.
- A reference to a struct that `#! implicit-refs` names.
- An error after the point where validation reached a limit on its steps or on the size or depth of its values. `stav check` prints a note that says where it stopped, and the editor shows a hint. Neither is an error of the file.

An interface that was written before interfaces held implicit parts does not say whether the application has any. Validation then assumes a part that may change anything, and checks no reference. To find more, write the interface again with an application that is built with a release of Stav that writes the `#! part` and `#! implicit-refs` lines, and install the result where the file finds it. Updating the `stav` command alone changes nothing, because the interface stays as it was written.

## Writing the interface of an application

An application does not write its interface by hand. `Host::interface` writes it from the host that the application checks with, so it cannot drift from what the application provides, as [Embedding in Rust](./embedding#host-interfaces) shows. It writes `#! part` and `#! implicit-refs` lines only for an application that has implicit parts or implicit reference targets, and a tool of an older release refuses an interface with either as [E0727](/reference/error-codes#e0727). The application then offers a command that prints it and one that installs it into `$XDG_DATA_HOME/stav/hosts/`, and its package installs it into `/usr/share/stav/hosts/`.

When a host function signature needs the built-in `Bytes` type and a declaration shadows that name, `Host::interface` uses a visible alias that preserves the type for callers. If it cannot find one, export fails with an error naming the module and function. Rename the shadowing declaration or define an alias where the built-in type is in scope and make it visible in the function's module.
