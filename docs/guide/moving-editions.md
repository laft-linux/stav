# Moving to a new edition

Every file of a program has an [edition](/reference/editions), which decides what its text means. A file keeps its edition until its own directive changes, so a file never has to move: every later release of Stav reads it with the same meaning, and files of different editions form one program. A file moves to a newer edition when its author wants what that edition brings, such as a new keyword or a changed rule for the fields that the file declares.

Moving a file by hand means reading every change of the new edition and finding each place where it applies. `stav fix` does that work and proves the result: it rewrites the file by the rules of the new edition and checks that the program still evaluates to the same value.

## Moving with `stav fix`

```sh
stav fix main.stav --edition <N>
```

The command moves `main.stav` to edition `N`, together with every other file of its program inside the root directory that is of an edition before `N`: the modules that it imports and the part files that it includes. The standard modules and the files of packages are never changed, and a file that is already of edition `N` or a later one is left as it is. [The `stav` command](/reference/cli#stav-fix) lists the options.

The files move one edition at a time, because the rules of each edition are written against the text of the edition before it. After every step, the command checks the program with the moved files, evaluates it, and compares its value with the value before the move. The files are written only when every step of every file succeeded, so a program is either moved completely or not at all.

## What a rewrite changes

A rewrite edits the file and does not write it again. Every byte that the new edition does not change stays as it was, comments, blank lines and layout included. Only two things change:

- The `#! edition` directive. An existing directive gets the new number in place, and a file without one gets the directive as its first line.
- Each construct whose meaning the new edition changes, rewritten into text that means the same in the new edition.

A file that was laid out as [`stav fmt`](/reference/cli#stav-fmt) lays it out stays that way. When a rewritten key is longer than the old one, the run of attributes around it is aligned again, so `stav fmt` changes nothing in the moved file.

The most common rewrite is for a name that the new edition reads as a keyword. A name that stands where the grammar also takes a string is quoted, and means what it meant before. That covers an attribute key, as in `labels.name = ...`, the key of an entry in a map or struct literal, as in `{ name = ... }`, and the label of a block, as in `service name { ... }`. The string is written with every character that needs it escaped.

## What needs a manual change

Some changes have no rewrite that keeps the value. A name that the new edition reserves cannot be quoted where it names a field, a binding, a function, a parameter, a variant or an import alias, and an operator whose result the new edition changes cannot be rewritten for every operand. Each such construct is [E0733](/reference/error-codes#e0733), and its help names a form that means the same in both editions, such as another name.

`stav fix` reports every E0733 of every file before it changes anything. Rewrite each construct in the form that the help names while the file is still in its old edition, check that the program gives the same value, and run `stav fix` again.

The new edition may also turn something that was an error into a value, for example a conflict that a new merge rule resolves. Such a change needs no rewrite, because no program that evaluated relied on the error.

## When the value changes

The rules of an edition are made to keep the value of every program, and the check after every step makes sure of it. A program that evaluates to another value after a step is [E0734](/reference/error-codes#e0734), which names the first attribute whose value differs. Such a difference is a mistake in a rule of Stav, and no file is changed. Report the program, and move the file by hand in the meantime.

A program whose entry names a [host interface](./host-interfaces) can be checked but has no value here, because only the application evaluates it. `stav fix` then compares no value, and says so in a note. Evaluate the moved files with the application before you keep them.

## Moving files in a host

An application that keeps its users' files moves them with `Checked::fix`, which returns the text of one file of a checked program moved to the edition after its own, or every E0733 of the file and no text. The application then checks the program with the moved texts, evaluates it, and compares the canonical JSON of the two values before it keeps the files:

```rust
use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let main = "struct Root { port: Int }\nport = 8080\n";
let host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
let checked = stav::check(&host, &root)?;
let before = checked.eval(&Limits::default())?.to_canonical_json()?;

let mut moved = MemoryLoader::new();
for (file, _) in checked.files() {
    if let Some(path) = checked.path(file) {
        moved = moved.with_file(path, checked.fix(file)?);
    }
}
let moved = stav::check(&Host::new(moved), &root)?;
let after = moved.eval(&Limits::default())?.to_canonical_json()?;
assert_eq!(after, before);
# Ok(())
# }
```

`Checked::path` gives the path of each file inside an import root, and `None` for the host's own sources and the files of packages, which the application does not move. A file of the newest edition comes back unchanged, so while edition 1 is the newest edition, `fix` returns every file as it is. A host that [bounds the editions](./embedding#editions) of a root raises its maximum before it moves files beyond it.
